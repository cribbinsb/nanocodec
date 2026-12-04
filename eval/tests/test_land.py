"""tools/dev/land.sh on a toy repository with stub checks (no lock, no queue).

Two branches landing at the same time both land (the compare-and-swap loser
rebases and retries); the revert guard refuses a stale tree (`--reverts SHA` passes); a
stale integration worktree is moved to the new head.
"""

from __future__ import annotations

import os
import shutil
import subprocess
from pathlib import Path

import pytest

REPO = Path(__file__).resolve().parents[2]
SCRIPTS = ("tools/dev/land.sh", "tools/dev/cargo-capped.sh", "tools/dev/land_priced.py",
           "tools/dev/land_stale_tree.py", "tools/dev/review_record.py")
#: The plan every candidate gets (land_scope.py format): no Rust, nothing to compile.
PLAN = "rust none\\ntouched\\npython\\nshell"
LAND_TIMEOUT_SECONDS = 25


def git(cwd: Path, *args: str) -> str:
    return subprocess.run(["git", *args], cwd=cwd, check=True, capture_output=True,
                          text=True).stdout.strip()


@pytest.fixture
def toy(tmp_path):
    """A repository on `integ` with land.sh, stub scope and guard, and its env."""
    repo = tmp_path / "repo"
    git(tmp_path, "init", "-q", "-b", "integ", str(repo))
    for script in SCRIPTS:
        (repo / script).parent.mkdir(parents=True, exist_ok=True)
        shutil.copy(REPO / script, repo / script)
    # the scope stub takes a second, so concurrent landers overlap
    (repo / "tools/dev/land_scope.py").write_text(f'import time\ntime.sleep(1)\nprint("{PLAN}")\n')
    (repo / "tools/dev/land_guard.py").write_text(
        "import os, sys\n"
        "if os.path.exists('STALE'):\n"
        "    sys.exit(print('land: REFUSED: the candidate undoes 1 upstream change(s)\\n"
        "Fix: rebuild the commit on the current tree', file=sys.stderr) or 1)\n"
        "if os.path.exists('BROKEN'):\n"
        "    raise RuntimeError('the guard itself broke')\n"
        "if os.path.exists('SLOW'):\n"
        "    __import__('time').sleep(5)\n")
    env = {**os.environ, "NC_LAND_TARGET": "integ", "NC_INTEGRATION_TREE": str(repo),
           "NC_DATA_ROOT": str(tmp_path / "data"), "CARGO_TARGET_DIR": str(tmp_path / "t"),
           "GIT_AUTHOR_NAME": "t", "GIT_AUTHOR_EMAIL": "t@t", "GIT_COMMITTER_NAME": "t",
           "GIT_COMMITTER_EMAIL": "t@t"}
    git(repo, "add", "-A")
    subprocess.run(["git", "commit", "-qm", "base"], cwd=repo, env=env, check=True)
    return tmp_path, repo, env


def branch(toy, name: str, file: str) -> Path:
    tmp, repo, env = toy
    tree = tmp / name
    git(repo, "worktree", "add", "-q", "-b", name, str(tree), "integ")
    (tree / file).write_text(name)
    git(tree, "add", "-A")
    subprocess.run(["git", "commit", "-qm", name], cwd=tree, env=env, check=True)
    return tree


def review(toy, tree: Path, verdict: str = "OK") -> None:
    """The reviewer's record for `tree`'s change as it stands (review_record.py)."""
    tmp, _, env = toy
    report = tmp / f"review-{tree.name}.md"
    report.write_text(f"{verdict}\n")
    subprocess.run(["python3", "tools/dev/review_record.py", "record", "--reviewer", "astra",
                    "--report", str(report), "--verdict", verdict], cwd=tree, env=env,
                   check=True, capture_output=True)


def land(toy, trees: list[Path], reviewed: bool = True,
         args: tuple[str, ...] = ()) -> list[subprocess.CompletedProcess]:
    """land.sh in every tree at once, each change reviewed first unless `reviewed` is False."""
    _, _, env = toy
    for tree in trees if reviewed else ():
        review(toy, tree)
    procs = [subprocess.Popen(["bash", "tools/dev/land.sh", *args], cwd=tree, env=env, text=True,
                              stdout=subprocess.PIPE, stderr=subprocess.STDOUT) for tree in trees]
    try:
        return [subprocess.CompletedProcess(p.args, p.wait(LAND_TIMEOUT_SECONDS), p.stdout.read())
                for p in procs]
    finally:
        for proc in procs:
            if proc.poll() is None:
                proc.kill()


def test_concurrent_landers_both_land_and_the_stale_integration_tree_follows(toy):
    trees = [branch(toy, "a", "f_a"), branch(toy, "b", "f_b")]
    results = land(toy, trees)
    assert [r.returncode for r in results] == [0, 0], [r.stdout for r in results]
    _, repo, _ = toy
    assert set(git(repo, "log", "--format=%s", "integ").split()[:2]) == {"a", "b"}
    # the integration worktree (integ checked out) holds the new head's files, clean
    assert git(repo, "status", "--porcelain", "--untracked-files=no") == ""
    assert (repo / "f_a").exists() and (repo / "f_b").exists()


def test_the_revert_guard_refuses_and_names_the_fix(toy):
    tree = branch(toy, "stale", "STALE")
    [result] = land(toy, [tree])
    assert result.returncode != 0 and "reverts other agents' work" in result.stdout
    _, repo, _ = toy
    assert git(repo, "log", "-1", "--format=%s", "integ") == "base"  # nothing landed


def test_a_guard_that_breaks_refuses(toy):
    """Fail closed: an unchecked candidate does not land."""
    tree = branch(toy, "broken", "BROKEN")
    [result] = land(toy, [tree])
    assert result.returncode != 0, result.stdout
    assert "land_guard.py failed (exit 1): the candidate is unchecked" in result.stdout


def test_a_guard_that_times_out_refuses(toy):
    tree = branch(toy, "slow", "SLOW")
    review(toy, tree)
    _, _, env = toy
    proc = subprocess.run(["bash", "tools/dev/land.sh"], cwd=tree,
                          env={**env, "NC_LAND_GUARD_TIMEOUT": "1"}, text=True,
                          capture_output=True, timeout=LAND_TIMEOUT_SECONDS)
    assert proc.returncode != 0 and "did not finish in 1s" in proc.stderr + proc.stdout


def test_a_reset_soft_squash_onto_a_moved_head_is_refused_by_the_real_guard(toy):
    """The 2026-11-21 incident in miniature: the branch's author squashes with `git reset
    --soft` onto an integration head that moved, so the commit carries the stale tree."""
    tmp, repo, env = toy
    shutil.copy(REPO / "tools/dev/land_guard.py", repo / "tools/dev/land_guard.py")
    (repo / "shared.py").write_text("".join(f"line {i}\n" for i in range(20)))
    commit = lambda cwd, message: subprocess.run(["git", "commit", "-qam", message], cwd=cwd,
                                                 env=env, check=True)
    git(repo, "add", "-A")
    commit(repo, "guard and shared file")
    tree = tmp / "mine"
    git(repo, "worktree", "add", "-q", "-b", "mine", str(tree), "integ")
    (tree / "mine.py").write_text("my change\n")
    git(tree, "add", "-A")
    commit(tree, "wip")
    # meanwhile another agent lands a change to shared.py
    other = (repo / "shared.py").read_text().replace("line 7\n", "line 7, improved\n")
    (repo / "shared.py").write_text(other)
    commit(repo, "other agent: improve line 7")
    # the squash: reset --soft onto the moved head keeps this tree's old shared.py
    git(tree, "reset", "-q", "--soft", "integ")
    commit(tree, "my change, squashed")
    [result] = land(toy, [tree])
    assert result.returncode != 0, result.stdout
    # land_stale_tree.py refuses it first: shared.py is back to its pre-image
    assert "shared.py: undoes" in result.stdout and "other agent: improve line 7" in result.stdout
    assert "  mine.py: undoes" not in result.stdout  # the branch's own change
    assert "improved" in (repo / "shared.py").read_text()  # the integration head is intact
    # a deliberate revert, named, lands
    sha = git(repo, "rev-parse", "--short", "integ")
    proc = subprocess.run(["bash", "tools/dev/land.sh", "--reverts", sha], cwd=tree, env=env,
                          text=True, capture_output=True, timeout=LAND_TIMEOUT_SECONDS)
    assert proc.returncode == 0, proc.stdout + proc.stderr


def test_a_rebase_conflict_is_refused_and_leaves_the_branch_as_it_was(toy):
    trees = [branch(toy, "a", "same"), branch(toy, "b", "same")]
    assert land(toy, trees[:1])[0].returncode == 0
    head = git(trees[1], "rev-parse", "HEAD")
    [result] = land(toy, trees[1:])
    assert result.returncode == 1 and "rebase conflict" in result.stdout
    assert git(trees[1], "rev-parse", "HEAD") == head


def test_rust_checks_build_from_the_slot_checkout_rewriting_only_changed_files(toy):
    """The pre-land cargo calls run in the slot's own checkout of the candidate, which a
    later candidate moves by rewriting only the files whose content differs: an unchanged
    crate keeps its mtime (cargo keeps its artifacts), a changed one is newer than them."""
    tmp, repo, env = toy
    (repo / "tools/dev/land_scope.py").write_text(
        'print("rust nanocodec-a\\ntouched nanocodec-a\\npython\\nshell")\n')
    for crate in ("a", "b"):
        (repo / f"crates/{crate}/src").mkdir(parents=True)
        (repo / f"crates/{crate}/src/lib.rs").write_text(f"// {crate}\n")
    log = tmp / "cargo.log"
    fake = tmp / "fake-cargo"
    fake.write_text(f'#!/usr/bin/env bash\necho "$PWD $1" >> {log}\n'
                    '[[ $1 == metadata ]] && echo \'{"packages": []}\'\nexit 0\n')
    fake.chmod(0o755)
    env["CARGO"] = str(fake)
    git(repo, "add", "-A")
    subprocess.run(["git", "commit", "-qm", "crates"], cwd=repo, env=env, check=True)
    slot = tmp / "data/worktrees/land-tree-1"

    first = branch(toy, "first", "crates/a/src/lib.rs")
    assert "landed" in land(toy, [first])[0].stdout
    assert {line.split()[0] for line in log.read_text().splitlines()} == {str(slot)}
    unchanged = (slot / "crates/b/src/lib.rs").stat().st_mtime_ns
    changed = (slot / "crates/a/src/lib.rs").stat().st_mtime_ns

    second = branch(toy, "second", "crates/a/src/lib.rs")
    assert "landed" in land(toy, [second])[0].stdout
    assert (slot / "crates/a/src/lib.rs").read_text() == "second"
    assert (slot / "crates/b/src/lib.rs").stat().st_mtime_ns == unchanged
    assert (slot / "crates/a/src/lib.rs").stat().st_mtime_ns > changed


def test_a_change_without_a_review_record_is_refused_and_told_how_to_get_one(toy):
    tree = branch(toy, "unreviewed", "f_u")
    [result] = land(toy, [tree], reviewed=False)
    assert result.returncode != 0
    assert "no review record exists for this exact change" in result.stdout
    assert "review_record.py record --reviewer astra" in result.stdout
    _, repo, _ = toy
    assert git(repo, "log", "-1", "--format=%s", "integ") == "base"


def test_an_edit_after_the_review_needs_a_new_one(toy):
    tmp, repo, env = toy
    tree = branch(toy, "edited", "f_e")
    review(toy, tree)
    (tree / "f_e").write_text("changed after the review")
    subprocess.run(["git", "commit", "-qam", "after review"], cwd=tree, env=env, check=True)
    [result] = land(toy, [tree], reviewed=False)
    assert result.returncode != 0 and "no review record" in result.stdout
    review(toy, tree, verdict="CHANGES")
    [result] = land(toy, [tree], reviewed=False)
    assert result.returncode != 0 and "verdict is 'CHANGES'" in result.stdout
    review(toy, tree)
    [result] = land(toy, [tree], reviewed=False)
    assert result.returncode == 0, result.stdout


def test_the_owner_override_lands_and_is_logged(toy):
    tmp, repo, _ = toy
    tree = branch(toy, "overridden", "f_o")
    [result] = land(toy, [tree], reviewed=False, args=("--owner-override", "hotfix, owner"))
    assert result.returncode == 0, result.stdout
    assert "OWNER OVERRIDE" in result.stdout
    log = (tmp / "data" / "run" / "reviews" / "overrides.log").read_text().splitlines()
    assert len(log) == 1 and '"reason": "hotfix, owner"' in log[0]
