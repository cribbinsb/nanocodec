"""land_stale_tree refuses a `reset --soft` squash onto a moved integration head.

Each case builds the stale tree the way the 2026-12-01 incidents did: the agent's branch
forks, the integration branch moves, and the agent squashes with `git reset --soft
integration`, keeping its old tree.
"""
import subprocess
import sys
from pathlib import Path

CHECK = Path(__file__).resolve().parents[2] / "tools" / "dev" / "land_stale_tree.py"


def git(repo, *args):
    return subprocess.run(["git", "-C", str(repo), "-c", "user.name=t", "-c", "user.email=t@t",
                           *args], check=True, capture_output=True, text=True).stdout.strip()


def commit(repo, files: dict, message: str):
    for name, text in files.items():
        if text is None:
            (repo / name).unlink()
        else:
            (repo / name).write_text(text)
    git(repo, "add", "-A")
    git(repo, "commit", "-qm", message)


def check(repo):
    return subprocess.run([sys.executable, str(CHECK), "integration"], cwd=repo,
                          capture_output=True, text=True)


def forked(tmp_path):
    """An agent branch with its own change to b.txt; integration then changes a.txt,
    adds c.txt and deletes d.txt."""
    repo = tmp_path / "repo"
    repo.mkdir()
    git(repo, "init", "-q", "-b", "integration")
    commit(repo, {"a.txt": "one\n", "b.txt": "base\n", "d.txt": "old\n"}, "base")
    git(repo, "checkout", "-qb", "agent")
    commit(repo, {"b.txt": "base\nagent work\n"}, "agent: b")
    git(repo, "checkout", "-q", "integration")
    commit(repo, {"a.txt": "one (other agent)\n"}, "other agent: a")
    commit(repo, {"c.txt": "new\n", "d.txt": None}, "other agent: add c, drop d")
    git(repo, "checkout", "-q", "agent")
    return repo


def squash_stale(repo, message="agent: squashed"):
    git(repo, "reset", "--soft", "integration")
    git(repo, "commit", "-qm", message)


def test_stale_squash_is_refused_naming_only_the_reverted_files(tmp_path):
    repo = forked(tmp_path)
    squash_stale(repo)
    result = check(repo)
    assert result.returncode == 1
    assert "a.txt: undoes" in result.stderr and "other agent: a" in result.stderr
    assert "c.txt: undoes" in result.stderr  # deletes a file integration added
    assert "d.txt: undoes" in result.stderr  # restores a file integration deleted
    assert "b.txt" not in result.stderr  # the agent's own change


def test_a_rebased_branch_passes(tmp_path):
    repo = forked(tmp_path)
    git(repo, "rebase", "-q", "integration")
    assert check(repo).returncode == 0


def test_a_deliberate_revert_naming_the_commit_passes(tmp_path):
    repo = forked(tmp_path)
    git(repo, "rebase", "-q", "integration")
    reverted = git(repo, "rev-parse", "integration~1")
    commit(repo, {"a.txt": "one\n"}, f"agent: undo a\n\nReverts: {reverted[:9]}")
    assert check(repo).returncode == 0


def test_an_unnamed_revert_of_one_file_is_refused(tmp_path):
    repo = forked(tmp_path)
    git(repo, "rebase", "-q", "integration")
    commit(repo, {"a.txt": "one\n"}, "agent: a back")
    result = check(repo)
    assert result.returncode == 1 and "a.txt: undoes" in result.stderr


def test_a_new_edit_of_a_file_integration_changed_passes(tmp_path):
    """New content is the agent's own work (land_guard.py compares its hunks)."""
    repo = forked(tmp_path)
    git(repo, "rebase", "-q", "integration")
    commit(repo, {"a.txt": "one (other agent)\nmine\n"}, "agent: extend a")
    assert check(repo).returncode == 0
