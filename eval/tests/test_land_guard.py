"""land_guard refuses a stale-tree landing (the 2fae95f `git reset --soft` case)."""
import subprocess
import sys
from pathlib import Path

GUARD = Path(__file__).resolve().parents[2] / "tools" / "dev" / "land_guard.py"


def git(repo, *args):
    return subprocess.run(["git", "-C", str(repo), *args], check=True, capture_output=True,
                          text=True).stdout.strip()


def commit(repo, files: dict, message: str):
    for name, text in files.items():
        (repo / name).write_text(text)
    git(repo, "add", "-A")
    git(repo, "-c", "user.name=t", "-c", "user.email=t@t", "commit", "-qm", message)


def guard(repo):
    return subprocess.run([sys.executable, str(GUARD), "integration"], cwd=repo,
                          capture_output=True, text=True)


def scenario(tmp_path):
    """An agent branch forks; integration then gains another agent's change."""
    repo = tmp_path / "repo"
    repo.mkdir()
    git(repo, "init", "-q", "-b", "integration")
    commit(repo, {"a.txt": "one\ntwo\nthree\n", "b.txt": "base\n"}, "base")
    git(repo, "checkout", "-qb", "agent")
    commit(repo, {"b.txt": "base\nagent work\n"}, "agent: b")
    git(repo, "checkout", "-q", "integration")
    commit(repo, {"a.txt": "one\nTWO (other agent)\nthree\n"}, "other agent: a")
    git(repo, "checkout", "-q", "agent")
    return repo


def test_reset_soft_squash_onto_moved_integration_is_refused(tmp_path):
    repo = scenario(tmp_path)
    # The mistake: squash by resetting onto the moved branch, keeping the old tree.
    git(repo, "reset", "--soft", "integration")
    git(repo, "-c", "user.name=t", "-c", "user.email=t@t", "commit", "-qm", "agent: squashed")
    result = guard(repo)
    assert result.returncode == 1
    assert "a.txt: reverts" in result.stderr and "other agent: a" in result.stderr
    assert "b.txt" not in result.stderr  # the agent's own change is fine


def test_a_proper_rebase_passes(tmp_path):
    repo = scenario(tmp_path)
    git(repo, "rebase", "-q", "integration")
    result = guard(repo)
    assert result.returncode == 0, result.stderr
    assert "b.txt" in result.stdout  # the file list is printed


def test_an_announced_revert_passes(tmp_path):
    repo = scenario(tmp_path)
    git(repo, "rebase", "-q", "integration")
    upstream = git(repo, "rev-parse", "integration")
    commit(repo, {"a.txt": "one\ntwo\nthree\n"}, f"revert the a.txt change\n\nReverts: {upstream[:9]}")
    assert guard(repo).returncode == 0


def test_an_upstream_change_already_reverted_upstream_is_not_flagged(tmp_path):
    repo = scenario(tmp_path)
    git(repo, "checkout", "-q", "integration")
    commit(repo, {"a.txt": "one\ntwo\nthree\n"}, "other agent: revert a")
    git(repo, "checkout", "-q", "agent")
    git(repo, "rebase", "-q", "integration")
    commit(repo, {"a.txt": "one\ntwo\nthree\nfour\n"}, "agent: extend a")
    assert guard(repo).returncode == 0


import pytest


def body(name):
    # Test functions end alike, so the end of the file looks the same after any append.
    return f"def {name}():\n    setup()\n    run()\n    assert ok\n"


@pytest.mark.parametrize("ours_first", [False, True])
def test_appending_next_to_an_upstream_append_is_not_a_revert(tmp_path, ours_first):
    """realuse2's false positive: both sides appended at the end of the same file.

    git apply anchors a hunk without trailing context at the end of the file;
    our appended test ends with the same lines as the upstream hunk's context,
    so the upstream append "applied" again at our new end of file.
    """
    repo = tmp_path / "repo"
    repo.mkdir()
    git(repo, "init", "-q", "-b", "integration")
    base = body("a") + "\n\n" + body("b")
    commit(repo, {"t.py": base}, "base")
    git(repo, "checkout", "-qb", "agent")
    commit(repo, {"t.py": base + "\n\n" + body("mine")}, "agent: append a test")
    git(repo, "checkout", "-q", "integration")
    theirs = "def theirs():\n    check(1)\n"  # ends unlike the others
    commit(repo, {"t.py": base + "\n\n" + theirs}, "other agent: append a test")
    git(repo, "checkout", "-q", "agent")
    subprocess.run(["git", "-C", str(repo), "rebase", "-q", "integration"], capture_output=True)
    # Resolve the append/append conflict by keeping both, as an agent would.
    tail = [body("mine"), theirs] if ours_first else [theirs, body("mine")]
    (repo / "t.py").write_text(base + "\n\n" + "\n\n".join(tail))
    git(repo, "add", "t.py")
    subprocess.run(["git", "-C", str(repo), "-c", "user.name=t", "-c", "user.email=t@t",
                    "-c", "core.editor=true", "rebase", "--continue"], capture_output=True)
    assert git(repo, "rev-parse", "--abbrev-ref", "HEAD") == "agent"
    result = guard(repo)
    assert result.returncode == 0, result.stderr


def test_editing_lines_an_upstream_commit_added_is_not_a_revert(tmp_path):
    """Our own follow-up edit to lines just landed upstream (f1f249e editing 2de4680)."""
    repo = scenario(tmp_path)
    git(repo, "rebase", "-q", "integration")
    commit(repo, {"a.txt": "one\nTWO (other agent, improved)\nthree\n"}, "agent: refine a")
    git(repo, "checkout", "-q", "integration")
    commit(repo, {"c.txt": "x\n"}, "unrelated")
    commit(repo, {"a.txt": "one\nTWO (other agent)\nthree\nfour\n"}, "other agent: append to a")
    git(repo, "checkout", "-q", "agent")
    subprocess.run(["git", "-C", str(repo), "rebase", "-q", "integration"], capture_output=True)
    (repo / "a.txt").write_text("one\nTWO (other agent, improved)\nthree\nfour\n")
    git(repo, "add", "a.txt")
    subprocess.run(["git", "-C", str(repo), "-c", "user.name=t", "-c", "user.email=t@t",
                    "-c", "core.editor=true", "rebase", "--continue"], capture_output=True)
    result = guard(repo)
    assert result.returncode == 0, result.stderr


LAND = GUARD.with_name("land.sh")


def overlaps(repo, old, new):
    """Run land.sh's `overlaps` function in `repo` (exit 0 = overlap)."""
    function = subprocess.run(["sed", "-n", "/^overlaps()/,/^}/p", str(LAND)], capture_output=True,
                              text=True, check=True).stdout
    return subprocess.run(["bash", "-c", function + f'\noverlaps "{old}" "{new}"'], cwd=repo).returncode == 0


def test_land_retry_needs_full_checks_only_when_new_upstream_commits_overlap(tmp_path):
    repo = scenario(tmp_path)          # integration changed a.txt; the agent changes b.txt
    git(repo, "rebase", "-q", "integration")
    checked = git(repo, "rev-parse", "integration")
    git(repo, "checkout", "-q", "integration")
    commit(repo, {"c.txt": "unrelated\n"}, "someone: c")
    disjoint = git(repo, "rev-parse", "HEAD")
    commit(repo, {"b.txt": "base\nupstream edit\n"}, "someone: b")
    overlapping = git(repo, "rev-parse", "HEAD")
    git(repo, "checkout", "-q", "agent")
    git(repo, "rebase", "-q", disjoint)
    assert not overlaps(repo, checked, disjoint)  # only c.txt arrived: build check suffices
    subprocess.run(["git", "-C", str(repo), "rebase", "-q", overlapping], capture_output=True)
    subprocess.run(["git", "-C", str(repo), "rebase", "--abort"], capture_output=True)
    assert overlaps(repo, checked, overlapping)  # b.txt arrived: full checks again
