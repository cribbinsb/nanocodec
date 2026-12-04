"""tools/dev/review_record.py: the change's identity is every commit's own diff byte for
byte; a rebase that leaves each commit's diff identical keeps the review, any edit does not."""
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


def test_a_record_passes_its_exact_change_only(tmp_path):
    reports = tmp_path / "reports"
    reports.mkdir()
    env = {"NC_DATA_ROOT": str(tmp_path / "data"), "NC_REVIEW_REPORTS": str(reports),
           "PATH": "/usr/bin:/bin", "HOME": str(tmp_path)}
    repo = tmp_path / "repo"
    repo.mkdir()
    git(repo, "init", "-q", "-b", "integ")
    commit(repo, "base.txt", "base\n")
    git(repo, "checkout", "-qb", "agent")
    commit(repo, "mine.py", "x = 1\n")
    report = reports / "astra-review-agent.md"
    report.write_text(f"LAND\n\nReviewed {git(repo, 'rev-parse', 'HEAD')}\n")
    assert tool(repo, env, "check").returncode == 1                    # no record yet
    assert tool(repo, env, "record", "--report", str(report)).returncode == 0
    assert tool(repo, env, "check").returncode == 0
    # the target moves in another file; a rebase keeps every commit's diff: review kept
    git(repo, "checkout", "-q", "integ")
    commit(repo, "other.txt", "other\n")
    git(repo, "checkout", "-q", "agent")
    git(repo, "rebase", "-q", "integ")
    assert tool(repo, env, "check").returncode == 0
    # indentation is content
    commit(repo, "mine.py", "    x = 1\n")
    refused = tool(repo, env, "check")
    assert refused.returncode == 1 and "no review record" in refused.stderr
