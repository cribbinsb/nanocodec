#!/usr/bin/env python3
"""Review records: land.sh lands a change only with the designated reviewer's LAND for it.

    python3 tools/dev/review_record.py record   --report REPORT [--target main]
    python3 tools/dev/review_record.py check    [--target main] [--generated SHA]
    python3 tools/dev/review_record.py override --reason TEXT [--target main] [--generated SHA]
    python3 tools/dev/review_record.py id       [--target main] [--generated SHA]

Owner rule, 2026-12-04: every commit is reviewed (by Astra) before it lands. Run in the
branch's worktree.

**The change's identity** is the SHA-256 of each commit's own diff, in order, from the merge
base with the target to HEAD, byte for byte (`git diff --binary --full-index`, whitespace and
blob ids included; each commit adds a separator, so an empty commit or an apply-then-revert
pair is part of it). Any edit to any commit's content needs a new review. A rebase keeps the
review only when it leaves every commit's diff byte-identical: upstream commits that touched
other files; a rebase over changes to the same files (new context, line numbers or blob
ids) needs a new review. Commit messages are not part of it (land.sh's `--reverts` trailer).
`--generated SHA` leaves out the one commit land.sh itself makes on top (the usage pages'
regenerated examples), which must be HEAD.

**A record** (`<data root>/run/reviews/<identity>.json`) is made only from the designated
reviewer's report: a file `REVIEWER_DIR/astra-review-*.md` whose first line is its verdict
(LAND, FIX FIRST or DO NOT LAND, read from the file, never given by the caller) and whose text
names the reviewed HEAD commit (its first 9 hex digits or more). It binds the identity, the
reviewed commit and base, the target, the report's path and SHA-256 and the verdict.

**check** passes only when the record exists for the exact identity, its report is unchanged
(same SHA-256: an edited or withdrawn report fails) and both say LAND. land.sh runs it with
the TARGET's copy of this file (a candidate cannot change its own gate), on the exact commit
it swaps onto the target, after every step that can add a commit.

**override** is the owner's bypass (`land.sh --owner-override REASON`): it asks on the
controlling terminal for the change's identity to be typed back, so it cannot run from a
job without a terminal (every agent's), and logs the identity, HEAD, user and reason to
reviews/overrides.log. All agents share one account: this guards against mistakes and
casual bypasses, not a determined forger with the same file access.
"""

from __future__ import annotations

import argparse
import datetime
import getpass
import hashlib
import json
import os
import subprocess
import sys
from pathlib import Path

REVIEWER = "astra"
REPORT_PREFIX = "astra-review-"
#: The verdicts a report's first line may hold; only the first lets a change land.
LANDING_VERDICT = "LAND"
VERDICTS = (LANDING_VERDICT, "FIX FIRST", "DO NOT LAND")
#: Hex digits of the reviewed commit the report must name.
COMMIT_DIGITS = 9
OVERRIDE_LOG = "overrides.log"
#: The characters of the identity the owner types back to override.
OVERRIDE_DIGITS = 12


def data_root() -> Path:
    return Path(os.environ.get("NC_DATA_ROOT", Path.home() / "nanocodec-data"))


def reviews_dir() -> Path:
    return data_root() / "run" / "reviews"


def reviewer_dir() -> Path:
    return Path(os.environ.get("NC_REVIEW_REPORTS", data_root() / "work"))


def git(*args: str) -> bytes:
    return subprocess.run(["git", *args], check=True, capture_output=True).stdout


def text(*args: str) -> str:
    return git(*args).decode().strip()


def identity(target: str, generated: str | None = None) -> tuple[str, list[str], str]:
    """(identity, the change's commits oldest first, base) of HEAD against `target`; the
    identity is empty when there is no commit."""
    base = text("merge-base", target, "HEAD")
    commits = text("rev-list", "--reverse", "--first-parent", f"{base}..HEAD").split()
    if generated:
        head = text("rev-parse", "HEAD")
        if text("rev-parse", generated) != head:
            raise SystemExit(f"refused: the generated commit {generated[:9]} is not HEAD")
        commits = commits[:-1]
    if not commits:
        return "", [], base
    digest = hashlib.sha256()
    for commit in commits:
        digest.update(b"\x00commit\x00")
        digest.update(git("diff", "--binary", "--full-index", "--no-renames", "--no-color",
                          f"{commit}^1", commit))
    return digest.hexdigest(), commits, base


def report_verdict(report: Path) -> str:
    """The report's verdict: its first non-empty line, which must be one of VERDICTS."""
    for line in report.read_text(errors="replace").splitlines():
        if line.strip():
            verdict = line.strip().strip("#*").strip()
            if verdict not in VERDICTS:
                raise SystemExit(f"refused: {report}'s first line is {line.strip()!r}, not a "
                                 f"verdict ({', '.join(VERDICTS)})")
            return verdict
    raise SystemExit(f"refused: {report} is empty")


def sha256(path: Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


def record_path(change: str) -> Path:
    return reviews_dir() / f"{change}.json"


def record(target: str, report: Path) -> Path:
    report = report.resolve()
    if report.parent != reviewer_dir().resolve() or not report.name.startswith(REPORT_PREFIX):
        raise SystemExit(f"refused: {report} is not a report of the designated reviewer "
                         f"({reviewer_dir()}/{REPORT_PREFIX}*)")
    if not report.is_file():
        raise SystemExit(f"refused: no review report at {report}")
    change, commits, base = identity(target)
    if not change:
        raise SystemExit(f"refused: the branch has no commit over {target}")
    head = commits[-1]
    if head[:COMMIT_DIGITS] not in report.read_text(errors="replace"):
        raise SystemExit(f"refused: {report.name} does not name the reviewed commit "
                         f"{head[:COMMIT_DIGITS]} (HEAD): it reviewed something else")
    verdict = report_verdict(report)
    path = record_path(change)
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps({
        "identity": change, "commits": commits, "reviewed_commit": head, "base": base,
        "target": target, "reviewer": REVIEWER, "report": str(report),
        "report_sha256": sha256(report), "verdict": verdict,
        "date": datetime.datetime.now(datetime.timezone.utc).isoformat(timespec="seconds")},
        indent=1) + "\n")
    return path


def check(target: str, generated: str | None = None) -> str | None:
    """None when the designated reviewer's LAND stands for this exact change, else why not and
    what to do."""
    change, commits, _ = identity(target, generated)
    if not change:
        return None
    path = record_path(change)
    found = json.loads(path.read_text()) if path.exists() else None
    if found is None:
        why = "no review record exists for this exact change"
    else:
        report = Path(found.get("report", ""))
        if found.get("identity") != change:
            why = "its record names another change"
        elif not report.is_file():
            why = f"its review report {report} is gone"
        elif sha256(report) != found.get("report_sha256"):
            why = f"its review report {report.name} changed since it was recorded (withdrawn?)"
        elif found.get("verdict") != LANDING_VERDICT or report_verdict(report) != LANDING_VERDICT:
            why = f"its review's verdict is {report_verdict(report)!r}, not {LANDING_VERDICT}"
        else:
            return None
    return (f"REFUSED: {why} (identity {change[:16]}, {len(commits)} commits, HEAD "
            f"{commits[-1][:COMMIT_DIGITS]}).\n"
            "Owner rule (2026-12-04): every commit is reviewed by Astra before it lands; any "
            "edit after the review needs a new one.\n"
            "To request a review: send the coordinator the branch, its commit range "
            f"(git log --oneline {target}..HEAD), a short summary and what you verified. When "
            "Astra's report says LAND, record it with:\n"
            "  python3 tools/dev/review_record.py record --report "
            f"{reviewer_dir()}/{REPORT_PREFIX}<name>.md\n"
            "Owner only, at a terminal: land.sh --owner-override 'REASON' (logged).")


def override(target: str, reason: str, generated: str | None = None) -> str:
    """The owner's bypass for this exact change, confirmed on the controlling terminal."""
    if not reason.strip():
        raise SystemExit("refused: an override needs a reason")
    change, commits, _ = identity(target, generated)
    try:  # read and write apart: a terminal opened "r+" in text mode is not seekable
        tty_in, tty_out = open("/dev/tty"), open("/dev/tty", "w")
    except OSError:
        raise SystemExit("refused: an owner override is confirmed at a terminal, and this "
                         "process has none") from None
    with tty_in, tty_out:
        tty_out.write(f"OWNER OVERRIDE of the review rule for {len(commits)} commits, identity "
                      f"{change[:OVERRIDE_DIGITS]}.\nType the identity shown to confirm: ")
        tty_out.flush()
        typed = tty_in.readline().strip()
    if not change or typed != change[:OVERRIDE_DIGITS]:
        raise SystemExit("refused: the override was not confirmed")
    line = json.dumps({
        "date": datetime.datetime.now(datetime.timezone.utc).isoformat(timespec="seconds"),
        "user": getpass.getuser(), "branch": text("rev-parse", "--abbrev-ref", "HEAD"),
        "head": text("rev-parse", "HEAD"), "identity": change, "reason": reason})
    log = reviews_dir() / OVERRIDE_LOG
    log.parent.mkdir(parents=True, exist_ok=True)
    with open(log, "a") as f:
        f.write(line + "\n")
    return f"OWNER OVERRIDE of the review rule, logged in {log}: {line}"


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    sub = ap.add_subparsers(dest="step", required=True)
    for name in ("id", "record", "check", "override"):
        p = sub.add_parser(name)
        p.add_argument("--target", default=os.environ.get("NC_LAND_TARGET", "main"))
        if name == "record":
            p.add_argument("--report", type=Path, required=True)
        else:
            p.add_argument("--generated", help="the commit land.sh made on top (HEAD)")
        if name == "override":
            p.add_argument("--reason", required=True)
    a = ap.parse_args()
    if a.step == "id":
        print(identity(a.target, a.generated)[0])
    elif a.step == "record":
        print(record(a.target, a.report))
    elif a.step == "check":
        why = check(a.target, a.generated)
        if why:
            print(f"land: {why}", file=sys.stderr)
            return 1
    else:
        print(override(a.target, a.reason, a.generated))
    return 0


if __name__ == "__main__":
    sys.exit(main())
