"""The monotone-ladder rule's two tools: the screen-side choice (nceval.preset_monotone) and
the landing check over the shipped presets (tools/ci/check_preset_monotone.py)."""

import sys
from pathlib import Path

from nceval import preset_monotone as pm

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "tools" / "ci"))
import check_preset_monotone as check  # noqa: E402


def rung(name, score, cpu=1.0):
    return pm.RungResult(name, score, score < 0, cpu)


def test_all_passing_is_monotone():
    choice = pm.choose([rung("fast", -0.5), rung("medium", -0.4), rung("slow", -0.3)])
    assert choice.monotone and choice.on == {"fast", "medium", "slow"} and choice.loss == 0


def test_checkerboard_gets_the_nearest_slow_end_run_for_a_cpu_cost():
    choice = pm.choose([rung("faster", -0.05), rung("fast", 0.2), rung("medium", -0.6),
                        rung("slow", -0.4)])
    assert not choice.monotone
    assert choice.toward == "slow" and choice.on == {"medium", "slow"}
    assert abs(choice.loss - 0.05) < 1e-9


def test_cpu_saving_runs_from_the_fast_end():
    choice = pm.choose([rung("veryfast", -0.3, -2), rung("medium", -0.1, -2),
                        rung("slower", 0.4, -2)])
    assert choice.toward == "fast" and choice.on == {"veryfast", "medium"} and choice.monotone


def test_monotone_patterns():
    assert check.monotone((0.0, 0.0, 1.0, 1.0))
    assert check.monotone((4.0, 2.0, 2.0, 1.0))
    assert not check.monotone((0.0, 1.0, 0.0))
    assert not check.monotone(("a", "b", "a"))


def test_pins_see_a_justification_in_their_comment_block():
    text = "# Non-monotone: x.y measured +0.5 / +0.6\nx.y = 1\n\nz.w = 2\n"
    assert check.pins(text) == {"x.y": (1.0, True), "z.w": (2.0, False)}


def test_the_shipped_presets_parse():
    patterns = check.patterns(check.Tree(None))
    assert patterns and all(len(p) > 1 for p, _ in patterns.values())
