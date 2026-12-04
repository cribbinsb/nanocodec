"""The monotone-ladder rule's two tools: the screen-side choice (nceval.preset_monotone) and
the landing check over the shipped presets (tools/ci/check_preset_monotone.py)."""

import sys
from pathlib import Path

import pytest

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


def test_the_work_tree_is_listed_without_git(tmp_path):
    """The build box's job tree has no .git: its files come from a walk, `*` crossing `/`
    as in a git pathspec, sorted, build output and hidden directories left out."""
    for path in ("crates/b/src/z.rs", "crates/a/lib.rs", "crates/a/target/gen.rs",
                 "crates/.hidden/x.rs", "crates/a/notes.md", "eval/other.rs"):
        (tmp_path / path).parent.mkdir(parents=True, exist_ok=True)
        (tmp_path / path).write_text("")
    assert check.work_tree_files("crates/*.rs", tmp_path) == ["crates/a/lib.rs",
                                                                  "crates/b/src/z.rs"]
    assert check.work_tree_files("crates/a/*.md", tmp_path) == ["crates/a/notes.md"]
    assert check.work_tree_files("missing/*.rs", tmp_path) == []


@pytest.mark.skipif(not (check.REPO / ".git").exists(), reason="no git checkout here")
def test_the_walk_lists_what_git_tracks():
    """On a checkout the walk and `git ls-files` agree on every pattern the checkers use
    (untracked files of a dirty tree aside)."""
    import subprocess
    for pattern in ("crates/*.rs", f"{check.PRESETS}/av1/*.toml"):
        tracked = subprocess.run(["git", "-C", str(check.REPO), "ls-files", pattern],
                                 capture_output=True, text=True, check=True).stdout.split()
        untracked = subprocess.run(["git", "-C", str(check.REPO), "ls-files", "--others",
                                    "--exclude-standard", pattern],
                                   capture_output=True, text=True, check=True).stdout.split()
        walked = set(check.Tree(None).files(pattern)) - set(untracked)
        assert sorted(walked) == sorted(tracked), pattern
