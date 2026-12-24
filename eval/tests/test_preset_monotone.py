"""The monotone-ladder rule's two tools: the screen-side choice (nceval.preset_monotone) and
the landing check over the shipped presets (tools/ci/check_preset_monotone.py)."""

import subprocess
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


def test_a_removed_rung_leaves_the_others_pattern_an_old_one():
    before = (("fast", 0.0), ("medium", 1.0), ("slow", 0.0), ("slower", 1.0))
    assert check.untouched(before[:3], before)
    assert not check.untouched((("fast", 0.0), ("medium", 2.0), ("slow", 0.0)), before)
    assert not check.untouched(before, None)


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


def test_a_checkout_lists_what_git_tracks(tmp_path):
    """In a checkout the listing is git's: an ignored stale copy of a declaration (a backup
    file) is not listed, so it cannot change the checks' answer; without .git the same tree
    is walked."""
    import subprocess
    (tmp_path / "crates/a/src").mkdir(parents=True)
    (tmp_path / "crates/a/src/lib.rs").write_text("decl!(x, 1);\n")
    (tmp_path / "crates/a/src/zz_backup.rs").write_text("decl!(x, 0);\n")
    (tmp_path / ".gitignore").write_text("zz_backup.rs\n")

    def git(*args):
        subprocess.run(["git", "-C", str(tmp_path), "-c", "user.name=t", "-c", "user.email=t@t",
                        *args], check=True, capture_output=True)
    git("init", "-q")
    git("add", "-A")
    git("commit", "-qm", "base")
    assert check.work_tree_listing("crates/*.rs", tmp_path) == ["crates/a/src/lib.rs"]
    # A linked worktree's .git is a file: still a checkout.
    git("worktree", "add", "-q", str(tmp_path / "linked"))
    linked = tmp_path / "linked"
    assert (linked / ".git").is_file()
    (linked / "crates/a/src/zz_backup.rs").write_text("decl!(x, 0);\n")
    assert check.work_tree_listing("crates/*.rs", linked) == ["crates/a/src/lib.rs"]


def test_a_git_error_in_a_checkout_fails(tmp_path):
    (tmp_path / ".git").write_text("gitdir: /nonexistent\n")
    with pytest.raises(subprocess.CalledProcessError):
        check.work_tree_listing("crates/*.rs", tmp_path)


def test_the_checkers_list_this_checkout_through_git():
    import subprocess as sp
    if not (check.REPO / ".git").exists():
        pytest.skip("no git checkout here")
    tracked = sp.run(["git", "-C", str(check.REPO), "ls-files", "crates/*.rs"],
                     capture_output=True, text=True, check=True).stdout.split()
    assert check.Tree(None).files("crates/*.rs") == sorted(tracked)
