"""tools/dev/review_record.py: the change's identity is every commit's own diff byte for
byte; a rebase that leaves each commit's diff identical keeps the review, any edit does not."""
import subprocess
import sys
from pathlib import Path

import pytest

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


def write_report(reports, repo, name, verdict="LAND", target="integ", head=None, base=None,
                 body=""):
    """The designated reviewer's report on `repo`'s HEAD, in the header format it writes."""
    head = head or git(repo, "rev-parse", "HEAD")
    base = base or git(repo, "merge-base", "integ", "HEAD")
    report = reports / f"astra-review-{name}.md"
    report.write_text(f"{verdict}\nReviewed: {base}..{head}\nTarget: {target}\n\n{body}")
    return report


@pytest.fixture
def agent(tmp_path):
    """(repo on branch `agent` with one commit over `integ`, reports dir, env)."""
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
    return repo, reports, env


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
    report = write_report(reports, repo, "agent")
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


def refused_record(repo, env, report, why):
    made = tool(repo, env, "record", "--report", str(report))
    assert made.returncode != 0 and why in made.stderr, made.stderr
    assert not (Path(env["NC_DATA_ROOT"]) / "run" / "reviews").exists()


def test_the_reviewed_head_is_read_from_the_header_only(agent):
    """External review 2026-12-04 (2nd, 4): the head's short sha anywhere in the text was
    enough; a revision mentioned as a comparison counted as the reviewed one."""
    repo, reports, env = agent
    head = git(repo, "rev-parse", "HEAD")
    parent = git(repo, "rev-parse", "HEAD~1")
    mentioned = reports / "astra-review-mention.md"
    mentioned.write_text(f"LAND\n\nCompared with {head}; reviewed {parent}.\n")
    refused_record(repo, env, mentioned, "must be exactly three lines")
    other = write_report(reports, repo, "other", head=parent, body=f"Mentions {head}.\n")
    refused_record(repo, env, other, "reviewed head")
    short = reports / "astra-review-short.md"
    short.write_text(f"LAND\nReviewed: {parent[:9]}..{head[:9]}\nTarget: integ\n")
    refused_record(repo, env, short, "must be exactly three lines")


def test_the_report_must_name_the_branchs_base_and_target(agent):
    repo, reports, env = agent
    refused_record(repo, env, write_report(reports, repo, "t", target="other"), "reviewed target")
    refused_record(repo, env, write_report(reports, repo, "b", base="0" * 40), "reviewed base")


def test_a_report_without_the_markdown_suffix_is_not_the_reviewers(agent):
    repo, reports, env = agent
    report = write_report(reports, repo, "suffix")
    renamed = report.with_suffix(".txt")
    report.rename(renamed)
    refused_record(repo, env, renamed, "designated reviewer")


def test_a_review_for_one_target_does_not_land_on_another(agent):
    """External review 2026-12-04 (2nd, 4): the same content approval could cross targets."""
    repo, reports, env = agent
    git(repo, "branch", "release", "integ")
    assert tool(repo, env, "record", "--report", str(write_report(reports, repo, "x"))).returncode == 0
    assert tool(repo, env, "check").returncode == 0
    elsewhere = subprocess.run([sys.executable, str(TOOL), "check", "--target", "release"],
                               cwd=repo, env=env, capture_output=True, text=True)
    assert elsewhere.returncode == 1 and "reviewed for target 'integ'" in elsewhere.stderr


def test_a_rewritten_target_history_is_not_the_reviewed_base(agent):
    """The base may only move forward: a rebase onto a target whose history was rewritten
    (the reviewed base not an ancestor) needs a new review, even with identical diffs."""
    repo, reports, env = agent
    assert tool(repo, env, "record", "--report", str(write_report(reports, repo, "x"))).returncode == 0
    old_base = git(repo, "merge-base", "integ", "HEAD")
    git(repo, "checkout", "-q", "integ")
    git(repo, "commit", "-q", "--amend", "-m", "base, rewritten")
    git(repo, "checkout", "-q", "agent")
    git(repo, "rebase", "-q", "--onto", "integ", old_base)
    refused = tool(repo, env, "check")
    assert refused.returncode == 1 and "is not an ancestor of the landing base" in refused.stderr


def test_a_message_edit_after_the_review_needs_a_new_one(agent):
    """External review 2026-12-04 (2nd, 4): landing guards read trailers (`Reverts:`,
    `Priced:`, `Exact:`) that were outside the reviewed identity."""
    repo, reports, env = agent
    assert tool(repo, env, "record", "--report", str(write_report(reports, repo, "x"))).returncode == 0
    git(repo, "commit", "-q", "--amend", "--no-edit", "--trailer", "Exact: streams identical")
    refused = tool(repo, env, "check")
    assert refused.returncode == 1 and "no review record" in refused.stderr


def test_a_merge_in_the_change_is_refused(agent):
    """External review 2026-12-04 (2nd, 4): first-parent diffs left a merge's side history
    out of the identity: it could land unreviewed."""
    repo, reports, env = agent
    git(repo, "checkout", "-qb", "side", "integ")
    commit(repo, "side.py", "unreviewed = True\n")
    git(repo, "checkout", "-q", "agent")
    git(repo, "merge", "-q", "--no-ff", "-m", "merge side", "side")
    report = write_report(reports, repo, "merge")
    refused_record(repo, env, report, "merge commit")
    refused = tool(repo, env, "check")
    assert refused.returncode != 0 and "merge commit" in refused.stderr


def test_the_generated_commit_left_out_holds_only_copies_of_their_sources(agent):
    """External review 2026-12-04 (3rd, 1): the exemption covered a whole directory, whatever
    the files in it were; now each file must be a declared copy, equal to its source."""
    repo, reports, env = agent
    assert tool(repo, env, "record", "--report", str(write_report(reports, repo, "x"))).returncode == 0
    copy = ("--generated-copy", "web/docs/examples/e.py=mine.py")
    commit(repo, "other.py", "x = 2\n")  # not a declared copy
    refused = tool(repo, env, "check", "--generated", git(repo, "rev-parse", "HEAD"), *copy)
    assert refused.returncode != 0 and "touches other.py, not a declared copy" in refused.stderr
    git(repo, "reset", "-q", "--hard", "HEAD~1")
    (repo / "web/docs/examples").mkdir(parents=True)
    commit(repo, "web/docs/examples/e.py", "not the source\n")
    refused = tool(repo, env, "check", "--generated", git(repo, "rev-parse", "HEAD"), *copy)
    assert refused.returncode != 0 and "is not a copy of the candidate's mine.py" in refused.stderr
    git(repo, "reset", "-q", "--hard", "HEAD~1")
    (repo / "web/docs/examples").mkdir(parents=True, exist_ok=True)
    (repo / "web/docs/examples/e.py").write_text("x = 1\n")
    (repo / "web/docs/examples/e.py").chmod(0o755)  # the source's bytes, another mode
    commit(repo, "web/docs/examples/e.py", "x = 1\n")
    refused = tool(repo, env, "check", "--generated", git(repo, "rev-parse", "HEAD"), *copy)
    assert refused.returncode != 0 and "is not a copy" in refused.stderr
    git(repo, "reset", "-q", "--hard", "HEAD~1")
    (repo / "web/docs/examples").mkdir(parents=True, exist_ok=True)
    commit(repo, "web/docs/examples/e.py", "x = 1\n")
    assert tool(repo, env, "check", "--generated", git(repo, "rev-parse", "HEAD"),
                *copy).returncode == 0


def test_the_header_is_exactly_the_three_lines_in_order(agent):
    """External review 2026-12-04 (3rd, 3): swapped fields, extra header lines and a decorated
    verdict were accepted."""
    repo, reports, env = agent
    head, base = git(repo, "rev-parse", "HEAD"), git(repo, "merge-base", "integ", "HEAD")
    for name, header in (("swapped", f"LAND\nTarget: integ\nReviewed: {base}..{head}"),
                         ("extra", f"LAND\nReviewed: {base}..{head}\nTarget: integ\nNote: x"),
                         ("decorated", f"**LAND**\nReviewed: {base}..{head}\nTarget: integ"),
                         ("leading", f"\nLAND\nReviewed: {base}..{head}\nTarget: integ")):
        report = reports / f"astra-review-{name}.md"
        report.write_text(header + "\n\nBody.\n")
        made = tool(repo, env, "record", "--report", str(report))
        assert made.returncode != 0, name
