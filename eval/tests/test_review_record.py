"""tools/dev/review_record.py: a review record names a change's exact content (its patch id):
any edit needs a new review, a clean rebase onto a moved target keeps it."""
import subprocess
import sys
from pathlib import Path

TOOL = Path(__file__).resolve().parents[2] / "tools" / "dev" / "review_record.py"


def git(repo, *args):
    return subprocess.run(["git", "-C", str(repo), "-c", "user.name=t", "-c", "user.email=t@t",
                           *args], check=True, capture_output=True, text=True).stdout.strip()


def tool(repo, env, *args):
    return subprocess.run([sys.executable, str(TOOL), *args, "--target", "integ"], cwd=repo,
                          env=env, capture_output=True, text=True)


def commit(repo, name, text):
    (repo / name).write_text(text)
    git(repo, "add", "-A")
    git(repo, "commit", "-qm", name)


def test_a_record_passes_its_change_only(tmp_path, monkeypatch):
    env = {"NC_DATA_ROOT": str(tmp_path / "data"), "PATH": "/usr/bin:/bin",
           "HOME": str(tmp_path)}
    repo = tmp_path / "repo"
    repo.mkdir()
    git(repo, "init", "-q", "-b", "integ")
    commit(repo, "base.txt", "base\n")
    git(repo, "checkout", "-qb", "agent")
    commit(repo, "mine.txt", "mine\n")
    report = tmp_path / "astra.md"
    report.write_text("verdict OK\n")
    assert tool(repo, env, "check").returncode == 1                    # no record yet
    assert tool(repo, env, "record", "--reviewer", "astra", "--report", str(report),
                "--verdict", "OK").returncode == 0
    assert tool(repo, env, "check").returncode == 0
    # the target moves elsewhere; a clean rebase keeps the patch id and the review
    git(repo, "checkout", "-q", "integ")
    commit(repo, "other.txt", "other\n")
    git(repo, "checkout", "-q", "agent")
    git(repo, "rebase", "-q", "integ")
    assert tool(repo, env, "check").returncode == 0
    # any edit after the review: refused
    commit(repo, "mine.txt", "mine, edited\n")
    refused = tool(repo, env, "check")
    assert refused.returncode == 1 and "no review record" in refused.stderr
    # a report that is missing refuses to record
    assert tool(repo, env, "record", "--reviewer", "astra", "--report",
                str(tmp_path / "none.md"), "--verdict", "OK").returncode != 0
