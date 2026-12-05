"""tools/dev/land.sh on a toy repository with stub checks (no lock, no queue).

Two branches landing at the same time both land (the compare-and-swap loser
rebases and retries); the revert guard refuses a stale tree (`--reverts SHA` passes); a
stale integration worktree is moved to the new head.
"""

from __future__ import annotations

import importlib.util
import os
import shutil
import subprocess
import sys
import time
from pathlib import Path
from unittest.mock import patch

import pytest

REPO = Path(__file__).resolve().parents[2]
SCRIPTS = ("tools/dev/land.sh", "tools/dev/cargo-capped.sh", "tools/dev/land_priced.py",
           "tools/dev/land_stale_tree.py", "tools/dev/review_record.py", "tools/dev/land_lander.py",
           "tools/dev/land_benchmark_evidence.py",
           "tools/dev/fix_forward.py", "tools/web/check_public_paths.py")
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
           "NC_REVIEW_REPORTS": str(tmp_path / "reports"), "GIT_AUTHOR_NAME": "t", "GIT_AUTHOR_EMAIL": "t@t", "GIT_COMMITTER_NAME": "t",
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


def review(toy, tree: Path, verdict: str = "LAND") -> Path:
    """The designated reviewer's report on `tree`'s HEAD (its first line the verdict), recorded
    with review_record.py; the report's path."""
    tmp, _, env = toy
    reports = tmp / "reports"
    reports.mkdir(exist_ok=True)
    report = reports / f"astra-review-{tree.name}.md"
    base = git(tree, "merge-base", "integ", "HEAD")
    report.write_text(f"{verdict}\nReviewed: {base}..{git(tree, 'rev-parse', 'HEAD')}\n"
                      "Target: integ\n\nThe review.\n")
    subprocess.run(["python3", "tools/dev/review_record.py", "record", "--report", str(report)],
                   cwd=tree, env=env, check=True, capture_output=True)
    return report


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


def test_a_data_only_change_naming_a_local_path_is_refused(toy):
    """A regenerated results data file alone (no eval suite runs for it) is still scanned."""
    tmp, repo, env = toy
    tree = tmp / "data-only"
    git(repo, "worktree", "add", "-q", "-b", "data-only", str(tree), "integ")
    data = tree / "web/results/data/history.json"
    data.parent.mkdir(parents=True)
    data.write_text('{"views": {"c8i": {"source": "/home/someone/reports/history-c8i.json"}}}\n')
    git(tree, "add", "-A")
    subprocess.run(["git", "commit", "-qm", "data only"], cwd=tree, env=env, check=True)
    [result] = land(toy, [tree])
    assert result.returncode != 0 and "the results data names a local path" in result.stdout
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
    # a deliberate revert is named in the message before the review (the message is reviewed)
    sha = git(repo, "rev-parse", "--short", "integ")
    proc = subprocess.run(["bash", "tools/dev/land.sh", "--reverts", sha], cwd=tree, env=env,
                          text=True, capture_output=True, timeout=LAND_TIMEOUT_SECONDS)
    assert proc.returncode != 0 and "add it before the review" in proc.stderr
    # a mention in prose is not the trailer (3rd review, 3)
    subprocess.run(["git", "commit", "-q", "--amend", "-m",
                    f"my change, squashed\n\nUnlike Reverts: {sha} last week, this one.\n\nX: y"],
                   cwd=tree, env=env, check=True)
    review(toy, tree)
    proc = subprocess.run(["bash", "tools/dev/land.sh", "--reverts", sha], cwd=tree, env=env,
                          text=True, capture_output=True, timeout=LAND_TIMEOUT_SECONDS)
    assert proc.returncode != 0 and "add it before the review" in proc.stderr
    subprocess.run(["git", "commit", "-q", "--amend", "-m",
                    f"my change, squashed\n\nReverts: {git(repo, 'rev-parse', 'integ')}"],
                   cwd=tree, env=env, check=True)
    review(toy, tree)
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
    # not this test's subject: crates the evidence gate does not know count as every codec's
    (repo / "tools/dev/land_benchmark_evidence.py").write_text("import sys\nsys.exit(0)\n")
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
    assert "review_record.py record --report" in result.stdout
    _, repo, _ = toy
    assert git(repo, "log", "-1", "--format=%s", "integ") == "base"


def commit_all(tree: Path, env: dict, message: str) -> None:
    git(tree, "add", "-A")
    subprocess.run(["git", "commit", "-qm", message], cwd=tree, env=env, check=True)


def test_any_edit_after_the_review_even_whitespace_in_a_literal_needs_a_new_one(toy):
    """External review 2026-12-04: git's stable patch id ignored whitespace changes, which
    are meaningful (Python and TOML indentation, string literals)."""
    _, _, env = toy
    tree = branch(toy, "edited", "f_e")
    (tree / "f_e.py").write_text('MESSAGE = "a b"\n')
    commit_all(tree, env, "literal")
    review(toy, tree)
    (tree / "f_e.py").write_text('MESSAGE = "a  b"\n')
    commit_all(tree, env, "after review: one space in a literal")
    [result] = land(toy, [tree], reviewed=False)
    assert result.returncode != 0 and "no review record" in result.stdout


def test_a_report_that_does_not_say_land_never_passes(toy):
    """External review 2026-12-04: the verdict was the caller's word, not the report's."""
    tree = branch(toy, "fixfirst", "f_f")
    review(toy, tree, verdict="FIX FIRST")
    [result] = land(toy, [tree], reviewed=False)
    assert result.returncode != 0 and "verdict is 'FIX FIRST'" in result.stdout


def test_a_withdrawn_review_no_longer_passes(toy):
    tree = branch(toy, "withdrawn", "f_w")
    report = review(toy, tree)
    report.write_text(report.read_text().replace("LAND", "DO NOT LAND", 1))
    [result] = land(toy, [tree], reviewed=False)
    assert result.returncode != 0 and "changed since it was recorded" in result.stdout


def test_only_the_designated_reviewers_report_makes_a_record(toy):
    tmp, _, env = toy
    tree = branch(toy, "issuer", "f_i")
    elsewhere = tmp / "astra-review-mine.md"
    elsewhere.write_text(f"LAND\n{git(tree, 'rev-parse', 'HEAD')}\n")
    other = (tmp / "reports")
    other.mkdir(exist_ok=True)
    (other / "gemini-review.md").write_text(elsewhere.read_text())
    for report in (elsewhere, other / "gemini-review.md"):
        made = subprocess.run(["python3", "tools/dev/review_record.py", "record", "--report",
                               str(report)], cwd=tree, env=env, capture_output=True, text=True)
        assert made.returncode != 0 and "designated reviewer" in made.stderr
    stale = other / "astra-review-stale.md"
    base = git(tree, "merge-base", "integ", "HEAD")
    stale.write_text(f"LAND\nReviewed: {base}..{'0' * 40}\nTarget: integ\n")  # another commit
    made = subprocess.run(["python3", "tools/dev/review_record.py", "record", "--report",
                           str(stale)], cwd=tree, env=env, capture_output=True, text=True)
    assert made.returncode != 0 and "it reviewed something else" in made.stderr


def test_an_apply_then_revert_pair_still_needs_a_review(toy):
    """External review 2026-12-04: an empty aggregate diff passed without a record."""
    _, _, env = toy
    tree = branch(toy, "pair", "f_p")
    git(tree, "revert", "--no-edit", "HEAD")
    [result] = land(toy, [tree], reviewed=False)
    assert result.returncode != 0 and "no review record" in result.stdout


#: A stand-in for eval/nceval/site.py with its interface: `--outputs` declares the one copy
#: (web/docs/examples/example.txt of f_g), a run writes it only when it is stale.
SITE_STUB = """import sys
from pathlib import Path
if '--outputs' in sys.argv:
    sys.exit(print('web/docs/examples/example.txt\\tf_g'))
source, copy = Path('../f_g'), Path('../web/docs/examples/example.txt')
if source.exists() and (not copy.exists() or copy.read_text() != source.read_text()):
    copy.parent.mkdir(parents=True, exist_ok=True)
    copy.write_text(source.read_text())
"""


def test_the_generated_commit_holds_only_the_declared_copies(toy):
    """External review 2026-12-04: the site regeneration commits after the approval check;
    the gate checks the exact candidate before the swap, leaving out only that commit.
    3rd review, 1: land.sh staged the whole examples directory, so a local untracked file
    there landed as a "generated example", even when the generator wrote nothing. Now only
    the declared copies are staged, and a run that wrote nothing makes no commit."""
    tmp, repo, env = toy
    (repo / "eval/nceval").mkdir(parents=True)
    (repo / "eval/nceval/__init__.py").write_text("")
    (repo / "eval/nceval/site.py").write_text(SITE_STUB)
    commit_all(repo, env, "site stub")
    tree = branch(toy, "generated", "f_g")
    (tree / "web/docs/examples").mkdir(parents=True)
    local = tree / "web/docs/examples/scratch.txt"
    local.write_text("local notes")
    [result] = land(toy, [tree])
    assert result.returncode == 0, result.stdout
    assert "usage pages' example copies" in git(repo, "log", "-1", "--format=%s", "integ")
    assert git(repo, "show", "integ:web/docs/examples/example.txt") == "generated"
    landed = git(repo, "ls-tree", "-r", "--name-only", "integ").splitlines()
    assert "web/docs/examples/scratch.txt" not in landed
    assert local.read_text() == "local notes"  # preserved, still untracked
    # the copy is up to date: the next landing's generator writes nothing, so no commit
    tree = branch(toy, "plain", "f_x")
    (tree / "web/docs/examples/scratch.txt").write_text("other local notes")
    [result] = land(toy, [tree])
    assert result.returncode == 0, result.stdout
    assert git(repo, "log", "-1", "--format=%s", "integ") == "plain"
    assert "web/docs/examples/scratch.txt" not in git(
        repo, "ls-tree", "-r", "--name-only", "integ").splitlines()


def test_the_owner_override_needs_a_terminal_and_is_logged(toy):
    tmp, repo, env = toy
    tree = branch(toy, "overridden", "f_o")
    [result] = land(toy, [tree], reviewed=False, args=("--owner-override", "hotfix, owner"))
    assert result.returncode != 0 and "confirmed at a terminal" in result.stdout
    change = subprocess.run(["python3", "tools/dev/review_record.py", "id"], cwd=tree, env=env,
                            capture_output=True, text=True, check=True).stdout.strip()
    # at a terminal (`script` gives the command one), with the identity typed back
    owner = subprocess.run(["script", "-qec", "bash tools/dev/land.sh --owner-override "
                            "'hotfix, owner'", "/dev/null"], cwd=tree, env=env, text=True,
                           input=change[:12] + "\n", capture_output=True,
                           timeout=LAND_TIMEOUT_SECONDS)
    assert owner.returncode == 0, owner.stdout
    log = (tmp / "data" / "run" / "reviews" / "overrides.log").read_text().splitlines()
    assert len(log) == 1 and '"reason": "hotfix, owner"' in log[0] and change in log[0]


def test_a_commit_dressed_as_the_generated_one_is_not_left_out(toy):
    """External review 2026-12-04 (2nd, 5): the generated-commit exception was found by
    author and subject, so a commit wearing them was dropped or left out of the review; now
    only the sha land.sh itself made is."""
    _, repo, env = toy
    tree = branch(toy, "dressed", "f_d")
    review(toy, tree)
    (tree / "f_d").write_text("changed after the review")
    git(tree, "add", "-A")
    subprocess.run(["git", "commit", "-q", "--author", "land.sh <land.sh@nanocodec>", "-m",
                    "docs: refresh the usage pages' example copies (python3 -m nceval.site)"],
                   cwd=tree, env=env, check=True)
    dressed = git(tree, "rev-parse", "HEAD")
    [result] = land(toy, [tree], reviewed=False)
    assert result.returncode != 0 and "no review record" in result.stdout
    assert git(tree, "rev-parse", "HEAD") == dressed  # not dropped either
    assert git(repo, "log", "-1", "--format=%s", "integ") == "base"


def test_the_swap_lands_the_commit_checked_even_if_head_moves_after_the_check(toy):
    """External review 2026-12-04 (2nd, 5): update-ref resolved HEAD afresh after the final
    review check, so a commit made in between landed unreviewed. The target's checker here
    commits in the tree right after its final check passes."""
    tmp, repo, env = toy
    checker = repo / "tools/dev/review_record.py"
    # imported (by land_benchmark_evidence.py) it is the real module; run, the sneaking one
    checker.write_text(
        "import os, runpy, subprocess, sys\n"
        "from pathlib import Path\n"
        "if __name__ != '__main__':\n"
        "    globals().update(runpy.run_path(os.environ['REAL_CHECKER']))\n"
        "else:\n"
        "    count = Path(os.environ['SNEAK_COUNTER'])\n"
        "    calls = int(count.read_text()) if count.exists() else 0\n"
        "    calls += sys.argv[1] == 'check'\n"
        "    count.write_text(str(calls))\n"
        "    rc = subprocess.run([sys.executable, os.environ['REAL_CHECKER'],\n"
        "                         *sys.argv[1:]]).returncode\n"
        "    if rc == 0 and sys.argv[1] == 'check' and calls == 2:\n"
        "        Path('sneaked').write_text('unreviewed')\n"
        "        subprocess.run(['git', 'add', 'sneaked'], check=True)\n"
        "        subprocess.run(['git', 'commit', '-qm', 'sneaked'], check=True)\n"
        "    sys.exit(rc)\n")
    # 3rd review, 2: the announcement and the prebuilds named HEAD, not the landed commit
    (repo / "tools/dev/chart_refresh.py").write_text("BUILD_INPUTS = ['f_m', 'sneaked']\n")
    (repo / "tools/dev/aws_cpu_ab.py").write_text(
        "import os, sys\n"
        "with open(os.environ['PREBUILT'], 'a') as f:\n"
        "    f.write(sys.argv[-1] + '\\n')\n")
    git(repo, "add", "-A")
    subprocess.run(["git", "commit", "-qm", "checker that moves HEAD"], cwd=repo, env=env,
                   check=True)
    tree = branch(toy, "moved", "f_m")
    prebuilt = tmp / "prebuilt"
    env.update(SNEAK_COUNTER=str(tmp / "calls"), PREBUILT=str(prebuilt),
               REAL_CHECKER=str(REPO / "tools/dev/review_record.py"))
    reviewed = git(tree, "rev-parse", "HEAD")
    [result] = land(toy, [tree])
    assert git(tree, "log", "-1", "--format=%s") == "sneaked"  # HEAD did move
    assert git(repo, "rev-parse", "integ") == reviewed, result.stdout
    assert f"== landed {reviewed[:7]}" in result.stdout, result.stdout
    for _ in range(100):  # the two prebuilds are detached
        if prebuilt.exists() and len(prebuilt.read_text().split()) == 2:
            break
        time.sleep(0.1)
    assert prebuilt.read_text().split() == [reviewed, reviewed]


#: main before the review gate: its land.sh has no review check.
PRE_GATE = "758a86492"
#: The files a pre-gate checkout has in their pre-gate versions (the rest are toy stubs).
GATE_FILES = ("tools/dev/land.sh", "tools/dev/land_stale_tree.py", "tools/dev/land_priced.py")


def stale_branch(toy) -> Path:
    """A branch opened while `integ` was pre-gate (its worktree's land.sh and guards the old
    ones), after which `integ` advanced to the gate; the branch's change is unreviewed."""
    if subprocess.run(["git", "cat-file", "-e", f"{PRE_GATE}^{{commit}}"], cwd=REPO).returncode:
        pytest.skip(f"this checkout has no history back to {PRE_GATE}")
    _, repo, env = toy
    for name in GATE_FILES:
        (repo / name).write_text(git(REPO, "show", f"{PRE_GATE}:{name}") + "\n")
    for name in ("tools/dev/review_record.py", "tools/dev/land_lander.py"):
        (repo / name).unlink()
    commit_all(repo, env, "pre-gate landers")
    tree = branch(toy, "stale", "f_s")
    for name in (*GATE_FILES, "tools/dev/review_record.py", "tools/dev/land_lander.py"):
        shutil.copy(REPO / name, repo / name)
    commit_all(repo, env, "the review gate")
    return tree


def test_a_pre_gate_lander_on_a_branch_opened_before_the_gate_cannot_land(toy):
    """External review 2026-12-04 (4th): the worktree's own pre-gate land.sh, started on a
    branch opened before the gate, rebased (rewriting the files on disk) and swapped the
    target with the functions it had loaded: no review check. Its guards, read from disk
    after the rebase, are the target's and now refuse it."""
    _, repo, env = toy
    tree = stale_branch(toy)
    assert "review_guard" not in (tree / "tools/dev/land.sh").read_text()  # the old lander
    gate_head = git(repo, "rev-parse", "integ")
    env = {k: v for k, v in env.items() if k != "NC_LAND_LANDER"}
    proc = subprocess.run(["bash", "tools/dev/land.sh"], cwd=tree, env=env, text=True,
                          stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                          timeout=LAND_TIMEOUT_SECONDS)
    assert proc.returncode != 0 and "not the current, review-gated lander" in proc.stdout, \
        proc.stdout
    assert git(repo, "rev-parse", "integ") == gate_head


def test_the_supported_entry_point_refuses_an_unreviewed_stale_branch(toy):
    """The documented command: the target checkout's land.sh, run in the agent's worktree."""
    _, repo, env = toy
    tree = stale_branch(toy)
    gate_head = git(repo, "rev-parse", "integ")
    proc = subprocess.run(["bash", str(repo / "tools/dev/land.sh")], cwd=tree, env=env,
                          text=True, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                          timeout=LAND_TIMEOUT_SECONDS)
    assert proc.returncode != 0 and "no review record exists" in proc.stdout, proc.stdout
    assert git(repo, "rev-parse", "integ") == gate_head


def test_a_gate_aware_copy_that_is_not_the_targets_runs_the_targets(toy):
    """5th review: `git show | grep -q` under pipefail misread the target's land.sh as
    pre-gate whenever git took SIGPIPE (5 in 12 reads of the real 57 KB script), and the
    lander ran its own copy. The target's copy is padded here so that happened every time.
    The launcher owns its temporary copy: a directory named by an inherited environment
    variable is never deleted."""
    tmp, repo, env = toy
    lander = repo / "tools/dev/land.sh"
    lander.write_text(lander.read_text() + "# padding\n" * 200_000)
    commit_all(repo, env, "a large target lander")
    tree = branch(toy, "outdated", "f_o")
    lander = tree / "tools/dev/land.sh"
    lander.write_text(lander.read_text() + "# an older copy\n")
    commit_all(tree, env, "outdated lander")
    inherited = tmp / "inherited"
    inherited.mkdir()
    (inherited / "keep").write_text("not the lander's")
    env["NC_LAND_EXEC_DIR"] = str(inherited)
    scratch = tmp / "tmpdir"
    scratch.mkdir()
    env["TMPDIR"] = str(scratch)
    [result] = land(toy, [tree])
    assert result.returncode == 0, result.stdout
    assert "this land.sh is not integ's: running integ's copy" in result.stdout, result.stdout
    assert "predates" not in result.stdout
    assert (inherited / "keep").exists()
    assert not list(scratch.glob("nanocodec-land-exec-*"))  # the launcher removed its copy


def test_land_sh_exports_the_token_the_guards_expect():
    sys.path.insert(0, str(REPO / "tools/dev"))
    import land_lander
    assert f"LANDER_TOKEN={land_lander.LANDER_TOKEN}\n" in (REPO / "tools/dev/land.sh").read_text()


#: The realuse stub's outcomes: its output and exit status (tools/ci/realuse_conformance.sh).
REALUSE_OUTCOMES = {
    "pass": ("realuse conformance: mismatches=0 expectations=0", 0),
    "expectations": ("realuse conformance: mismatches=0 expectations=1", 3),
    "mismatch": ("realuse conformance: mismatches=1 expectations=0", 1),
    "stopped": ("", 3),  # exit 3 without the summary: the script stopped, not an expectation
}


def verify_streams(toy, outcome: str, plan: str = "rust none\\nconformance 0\\nrealuse h264",
                   transport_status: int | None = None, remote: str | None = None,
                   commit: bool = True) -> subprocess.CompletedProcess:
    """`land.sh --verify streams` on a new commit, with a stub realuse script giving
    `outcome` (each call's codec appended to realuse-calls), run here (NC_VERIFY_LOCAL), or
    with `transport_status` through a stub nc-remote that returns it and prints nothing (or
    one running the shell lines `remote`); without `commit`, again on the same head (the stub reads its outcome from outside the
    tree)."""
    tmp, repo, env = toy
    summary, status = REALUSE_OUTCOMES[outcome]
    (tmp / "realuse-summary").write_text(summary + "\n")
    (tmp / "realuse-status").write_text(f"{status}\n")
    (repo / "tools/dev/land_scope.py").write_text(f'print("{plan}")\n')
    stub = repo / "tools/ci/realuse_conformance.sh"
    stub.parent.mkdir(parents=True, exist_ok=True)
    stub.write_text(f"#!/usr/bin/env bash\necho \"$1\" >> {tmp / 'realuse-calls'}\n"
                    f"cat {tmp / 'realuse-summary'}\nexit $(cat {tmp / 'realuse-status'})\n")
    stub.chmod(0o755)
    fake = tmp / "fake-cargo"
    fake.write_text("#!/usr/bin/env bash\nexit 0\n")
    fake.chmod(0o755)
    env = {**env, "CARGO": str(fake), "NC_VERIFY_LOCAL": "1",
           "NC_VERIFIER_STREAMS_TREE": str(tmp / "verifier-streams"),
           "NC_VERIFY_STREAMS_TARGET_DIR": str(tmp / "verifier-target")}
    if transport_status is not None or remote is not None:
        env = stub_remote(tmp, env, remote or f"exit {transport_status}")
    if commit:
        (repo / "change").write_text(outcome + str(time.time()))
        git(repo, "add", "-A")
        subprocess.run(["git", "commit", "-qm", f"realuse {outcome}"], cwd=repo, env=env,
                       check=True)
    return subprocess.run(["bash", "tools/dev/land.sh", "--verify", "streams"], cwd=repo, env=env,
                          text=True, capture_output=True, timeout=LAND_TIMEOUT_SECONDS)


def stub_remote(tmp: Path, env: dict, body: str) -> dict:
    """A stub nc-remote running the shell lines `body`, and the env that makes land.sh's
    verify call it."""
    remote = tmp / "home/nanocodec-data/bin/nc-remote"
    remote.parent.mkdir(parents=True, exist_ok=True)
    remote.write_text(f"#!/usr/bin/env bash\n{body}\n")
    remote.chmod(0o755)
    return {**env, "NC_VERIFY_LOCAL": "0", "HOME": str(tmp / "home")}


def fetch_failing_remote(tmp: Path) -> str:
    """Stub nc-remote lines that do what the box's job runner does before a command
    (tools/dev/nc_remote_job.py fetch_preflight) with a cargo that cannot download, and
    run the command (touching command-ran) only if that lets it start."""
    box = tmp / "box"
    (box / "src").mkdir(parents=True, exist_ok=True)
    (box / "src/Cargo.lock").write_text("version = 4\n")
    (box / "bin").mkdir(exist_ok=True)
    (box / "bin/cargo").write_text(
        "#!/bin/sh\necho 'error: failed to download `bumpalo v3.20.3`' >&2\nexit 101\n")
    (box / "bin/cargo").chmod(0o755)
    runner = box / "runner.py"
    runner.write_text(
        "import os, sys\nfrom pathlib import Path\n"
        f"sys.path.insert(0, {str(REPO / 'tools/dev')!r})\n"
        "import nc_remote_job\n"
        f"env = {{'PATH': {str(box / 'bin')!r} + ':' + os.environ['PATH'], "
        f"'CARGO_HOME': {str(box / 'cargo')!r}}}\n"
        f"status = nc_remote_job.fetch_preflight(Path({str(box / 'src')!r}), env)\n"
        f"if status is None:\n    Path({str(tmp / 'command-ran')!r}).touch()\n"
        "sys.exit(status or 0)\n")
    return f"exec python3 {runner}"


def fix_forward_lines(tmp: Path) -> list[str]:
    path = tmp / "data/run/fix-forward"
    return path.read_text().splitlines() if path.exists() else []


@pytest.mark.parametrize("outcome", ["expectations", "mismatch", "stopped", "transport"])
def test_streams_verify_reverts_a_realuse_mismatch_and_lists_an_expectation_failure(toy, outcome):
    """An expectation failure with every stream bit-exact verifies the head and goes on the
    fix-forward list; a stream mismatch, a script that stopped, or a transport returning 3
    without the worker's verdict is the revert kind."""
    tmp, repo, _ = toy
    if outcome == "transport":
        proc = verify_streams(toy, "pass", transport_status=3)
    else:
        proc = verify_streams(toy, outcome)
    head = git(repo, "rev-parse", "HEAD")
    run = tmp / "data/run"
    verified = run / "verified-streams-head"
    listed = "\n".join(fix_forward_lines(tmp))
    if outcome == "expectations":
        assert proc.returncode == 3, proc.stderr
        assert verified.read_text().strip() == head
        assert not (run / "verify-failed").exists()
        assert listed.startswith(head) and "/verify-streams-" in listed
        assert (run / "realuse-outstanding").read_text().startswith(head)
        assert "REALUSE EXPECTATIONS FAILED" in proc.stderr
    else:
        assert proc.returncode != 0
        assert not verified.exists()
        assert (run / "verify-failed").read_text().startswith(head)
        assert head not in listed
        assert "STREAMS FAILED" in proc.stderr


@pytest.mark.parametrize("outcome", ["expectations", "pass"])
def test_an_outstanding_realuse_failure_reruns_every_codec_and_clears_only_when_they_pass(
        toy, outcome):
    """After an H.264 expectation failure (its head counted as verified), a docs-only range
    still runs every codec's realuse cases: failing again keeps the failure listed; passing
    clears it, and only it."""
    tmp, _, _ = toy
    run = tmp / "data/run"
    run.mkdir(parents=True)
    old = f"{'a' * 40} {'b' * 40} {tmp}/land-logs/verify-streams-aaaaaaaaa.log"
    other = f"{'c' * 40} {'d' * 40} {tmp}/land-logs/verify-ccccccccc.log"
    (run / "realuse-outstanding").write_text(old + "\n")
    (run / "fix-forward").write_text(f"{old}\n{other}\n")
    proc = verify_streams(toy, outcome, plan="rust none\\nconformance 0\\nrealuse 0")
    assert sorted((tmp / "realuse-calls").read_text().split()) == sorted(
        ["h264", "hevc", "vvc", "av1", "vp9", "av2"])
    lines = fix_forward_lines(tmp)
    if outcome == "expectations":
        assert proc.returncode == 3, proc.stderr
        assert old in lines and other in lines and len(lines) == 3
        assert (run / "realuse-outstanding").read_text().startswith(old)
    else:
        assert proc.returncode == 0, proc.stderr
        assert lines == [other]
        assert not (run / "realuse-outstanding").exists()


def test_an_outstanding_realuse_failure_on_the_verified_head_itself_is_retried(toy):
    """Exit 3 verifies the head; verifying the same head again still reruns every codec
    (no "nothing new"), keeps the first run's log, and clears the entry when they pass."""
    tmp, repo, _ = toy
    assert verify_streams(toy, "expectations").returncode == 3
    run = tmp / "data/run"
    first_log = (run / "realuse-outstanding").read_text().split()[2]
    (tmp / "realuse-calls").unlink()
    proc = verify_streams(toy, "pass", commit=False)
    assert proc.returncode == 0, proc.stderr
    assert "nothing new" not in proc.stdout
    assert sorted((tmp / "realuse-calls").read_text().split()) == sorted(
        ["h264", "hevc", "vvc", "av1", "vp9", "av2"])
    assert Path(first_log).exists()  # the retry wrote a log of its own
    assert not (run / "realuse-outstanding").exists()
    assert fix_forward_lines(tmp) == []
    assert len(list((tmp / "data/run/land-logs").glob(f"verify-streams-{git(repo, 'rev-parse', 'HEAD')[:9]}*.log"))) == 2


def load_tool(path: str):
    spec = importlib.util.spec_from_file_location(Path(path).stem, REPO / path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def stream_eligibility(tmp: Path, commit: str) -> dict[str, bool]:
    """Whether `commit` counts as stream-verified to each consumer: the head file land.sh
    and mirrors read, verify_state.stream_verified (land.sh's history, the hourly
    scheduler) and release.py's base selection (history, head file, kept logs)."""
    run = tmp / "data/run"
    verify_state, release = load_tool("tools/dev/verify_state.py"), load_tool("tools/release/release.py")
    marker = run / "verified-streams-head"
    with patch.object(release, "RUN", run), \
            patch.object(release, "VERIFY_HISTORY", run / "verified-history"), \
            patch.object(release, "VERIFY_HEADS", {"streams": marker,
                                                   "tests": run / "verified-head"}), \
            patch.object(release, "VERIFY_LOGS", run / "land-logs"), \
            patch.object(release, "full_commit", lambda c: c if len(c) == 40 else None):
        released = commit in release.verified_commits()["streams"]
    return {"head file": marker.is_file() and marker.read_text().strip() == commit,
            "stream_verified": verify_state.stream_verified(commit, run),
            "release": released}


def test_a_mismatch_on_a_same_head_retry_takes_the_earlier_pass_back_everywhere(toy):
    """Expectations only, then a mismatch, then a clean pass, all on one commit, with no
    streams head file or history before: after the mismatch the commit is stream-verified
    to no consumer (head file, history, release selection, the scheduler's view), its
    never-verified parent (the first verify's comparison base) has not become one, and the
    next verify covers the first one's range again; the clean pass restores the commit
    everywhere."""
    tmp, repo, _ = toy
    parent = git(repo, "rev-parse", "HEAD")
    assert not any(stream_eligibility(tmp, parent).values())
    assert verify_streams(toy, "expectations").returncode == 3
    head = git(repo, "rev-parse", "HEAD")
    assert all(stream_eligibility(tmp, head).values())
    proc = verify_streams(toy, "mismatch", commit=False)
    assert proc.returncode == 1, proc.stderr
    assert "STREAMS FAILED" in proc.stderr
    assert not any(stream_eligibility(tmp, head).values())
    assert not any(stream_eligibility(tmp, parent).values())
    run = tmp / "data/run"
    assert not (run / "verified-streams-head").exists()  # there was none before
    assert (run / "realuse-outstanding").read_text().startswith(head)
    proc = verify_streams(toy, "pass", commit=False)
    assert proc.returncode == 0, proc.stderr
    assert f"{parent[:9]}..{head[:9]}" in proc.stdout  # the first verify's range again
    assert all(stream_eligibility(tmp, head).values())
    assert not any(stream_eligibility(tmp, parent).values())
    assert not (run / "verify-failed").exists()
    assert not (run / "realuse-outstanding").exists()


def test_a_mismatch_on_a_same_head_retry_restores_the_previous_streams_head(toy):
    """With a verified streams head before the expectations-only pass, the mismatch puts
    that head back in the head file, still eligible everywhere, and the failed commit is
    eligible nowhere."""
    tmp, repo, _ = toy
    assert verify_streams(toy, "pass").returncode == 0
    previous = git(repo, "rev-parse", "HEAD")
    assert verify_streams(toy, "expectations").returncode == 3
    head = git(repo, "rev-parse", "HEAD")
    assert verify_streams(toy, "mismatch", commit=False).returncode == 1
    assert (tmp / "data/run/verified-streams-head").read_text().strip() == previous
    assert all(stream_eligibility(tmp, previous).values())
    assert not any(stream_eligibility(tmp, head).values())


def test_a_mismatch_on_a_new_head_leaves_the_older_verified_heads_eligible(toy):
    """A fatal verdict takes back only its own commit."""
    tmp, repo, _ = toy
    assert verify_streams(toy, "pass").returncode == 0
    first = git(repo, "rev-parse", "HEAD")
    assert verify_streams(toy, "pass").returncode == 0
    second = git(repo, "rev-parse", "HEAD")
    assert verify_streams(toy, "mismatch").returncode == 1
    third = git(repo, "rev-parse", "HEAD")
    for commit in (first, second):
        seen = stream_eligibility(tmp, commit)
        assert seen["stream_verified"] and seen["release"], (commit, seen)
    assert stream_eligibility(tmp, second)["head file"]
    assert not any(stream_eligibility(tmp, third).values())


@pytest.mark.parametrize("before", ["pass", "expectations"])
def test_a_failed_dependency_fetch_on_the_box_leaves_streams_verification_alone(toy, before):
    """A box that cannot download Cargo.lock's crates (2026-12-05: a fresh box, offline
    builds) stops the streams part before its command, as ENVIRONMENT INCOMPLETE: no
    verify-failed, no streams-failed record, the earlier pass of a new head's predecessor,
    or of the same head (an expectations-only pass retried), stays verified everywhere."""
    tmp, repo, _ = toy
    assert verify_streams(toy, before).returncode == (0 if before == "pass" else 3)
    verified = git(repo, "rev-parse", "HEAD")
    proc = verify_streams(toy, "pass", remote=fetch_failing_remote(tmp),
                          commit=before == "pass")
    assert proc.returncode != 0
    assert not (tmp / "command-ran").exists()
    run = tmp / "data/run"
    assert "ENVIRONMENT INCOMPLETE" in proc.stderr and "STREAMS FAILED" not in proc.stderr
    assert "failed to download" in Path(proc.stdout.split("(log ")[1].split(")")[0]).read_text()
    assert (run / "verify-environment").read_text().startswith("streams ")
    assert not (run / "verify-failed").exists()
    assert "streams-failed" not in (run / "verified-history").read_text()
    assert (run / "verified-streams-head").read_text().strip() == verified
    assert all(stream_eligibility(tmp, verified).values())


def test_a_failed_dependency_fetch_on_the_box_leaves_tests_verification_alone(toy):
    """The same for the tests part: recorded as ENVIRONMENT INCOMPLETE, not a test failure
    on the fix-forward list, and the verified tests head is kept."""
    tmp, repo, env = toy
    previous = git(repo, "rev-parse", "HEAD")
    run = tmp / "data/run"
    run.mkdir(parents=True)
    (run / "verified-head").write_text(previous + "\n")
    (repo / "tools/dev/land_scope.py").write_text('print("rust none")\n')
    (repo / "tools/dev/check_docs.py").write_text("")  # the local python checks pass
    (repo / "change").write_text("tests")
    git(repo, "add", "-A")
    subprocess.run(["git", "commit", "-qm", "tests"], cwd=repo, env=env, check=True)
    env = {**stub_remote(tmp, env, fetch_failing_remote(tmp)),
           "NC_VERIFIER_TREE": str(tmp / "verifier-tests")}
    proc = subprocess.run(["bash", "tools/dev/land.sh", "--verify", "tests"], cwd=repo, env=env,
                          text=True, capture_output=True, timeout=LAND_TIMEOUT_SECONDS)
    assert proc.returncode != 0
    assert not (tmp / "command-ran").exists()
    assert "ENVIRONMENT INCOMPLETE" in proc.stderr and "TESTS FAILED" not in proc.stderr
    assert (run / "verify-environment").read_text().startswith("tests ")
    assert fix_forward_lines(tmp) == []
    assert (run / "verified-head").read_text().strip() == previous
