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
