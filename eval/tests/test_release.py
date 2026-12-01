"""tools/release/release.py: the plan's stage overlap and the stages' guards (no stage runs)."""
import argparse
import importlib.util
import threading
from pathlib import Path
from unittest.mock import patch

import pytest

TOOL = Path(__file__).resolve().parents[2] / "tools" / "release" / "release.py"
spec = importlib.util.spec_from_file_location("release", TOOL)
release = importlib.util.module_from_spec(spec)
spec.loader.exec_module(release)


def make_release(tmp_path, **flags) -> "release.Release":
    args = argparse.Namespace(**{
        "version": "9.9.9", "commit": None, "start": None, "only": None, "pipe_clean": False,
        "real": True, "over_budget": False, "yes_publish": False, **flags})
    with patch.object(release, "RELEASE_ROOT", tmp_path):
        return release.Release(args)


def test_crates_and_github_overlap_and_a_plan_over_the_limit_stops(tmp_path):
    """The plan's end is the longest path through STAGE_NEEDS, not the stages' sum."""
    run = make_release(tmp_path)
    run.plan(list(release.STAGES))
    with patch.dict(release.STAGE_MINUTES, {"pgo": release.MAX_RELEASE_MINUTES}), \
         pytest.raises(SystemExit, match="over the"):
        run.plan(list(release.STAGES))
    assert release.STAGE_NEEDS["publish"] == ("crates", "github")
    assert "charts" not in release.STAGES


def test_a_stage_waits_for_what_it_needs_and_a_failure_stops_its_dependents(tmp_path):
    run = make_release(tmp_path)
    run.running = {"pgo": threading.Event()}
    run.failed.add("pgo")
    run.running["pgo"].set()
    with pytest.raises(SystemExit):
        run.wait_for("pgo")
    with pytest.raises(SystemExit):  # neither in this run nor recorded
        run.wait_for("crates")
    run.state["stages"]["crates"] = {"minutes": 1}
    run.wait_for("crates")


def test_crates_run_the_release_trees_own_script(tmp_path):
    """2026-11-20: the launch tree's script published the launch tree (0.4.0)."""
    run = make_release(tmp_path, yes_publish=True)
    run.tree = tmp_path / "release-tree"
    run.tree.mkdir()
    (run.tree / "Cargo.toml").write_text('[workspace.package]\nversion = "9.9.9"\n')
    commands = []
    with patch.object(release, "run", lambda command, **_: commands.append(command)):
        run.stage_crates()
    assert commands == [["bash", str(run.tree / "tools/release/publish_crates.sh"),
                         "--yes-publish"]]
    (run.tree / "Cargo.toml").write_text('[workspace.package]\nversion = "9.9.8"\n')
    with pytest.raises(SystemExit, match="not 9.9.9"):
        run.stage_crates()


def test_the_launch_tree_must_contain_the_release_base():
    head = release.git("rev-parse", "HEAD")
    release.check_launch_tree(release.git("rev-parse", "HEAD~1"))
    child = release.git("commit-tree", f"{head}^{{tree}}", "-p", head, "-m", "later")
    with pytest.raises(SystemExit, match="contains the release base"):
        release.check_launch_tree(child)


def test_the_github_stage_keeps_a_tag_and_release_already_published():
    """2026-11-20: a resume tried to push a second v0.5.0 tag object (refused)."""
    assert release.github_actions(None, "t1", False) == ["push", "release"]
    assert release.github_actions("t1", "t1", False) == ["release"]
    assert release.github_actions("t1", "t1", True) == []
    with pytest.raises(SystemExit, match="another tree"):
        release.github_actions("t0", "t1", True)
