#!/usr/bin/env python3
"""Review records: land.sh lands a change only after a reviewer passed its exact content.

    python3 tools/dev/review_record.py id       [--target main]
    python3 tools/dev/review_record.py record   --reviewer astra --report PATH --verdict OK \\
                                                [--target main]
    python3 tools/dev/review_record.py check    [--target main]
    python3 tools/dev/review_record.py override --reason TEXT [--target main]

Owner rule, 2026-12-04: every commit is reviewed (by Astra) before it lands. Run in the
branch's worktree. A change is identified by its patch id: `git patch-id --stable` of the
diff from its merge base with the target to HEAD. That id names the content exactly (any later
edit changes it, so it needs a new review) yet survives land.sh's rebase onto a moved target
when the rebase changes nothing of the patch, which a tree hash would not (every landing by
anyone moves the tree). The record, `<data root>/run/reviews/<patch id>.json`, also names the
reviewed HEAD commit and tree, for the audit.

`record` writes a record from the reviewer's report (the report file must exist; the verdict
is copied as given: only OK lets the change land). `check` exits 0 when an OK record exists for
the current change, else 1 with how to request a review. `override` is the owner's explicit
bypass (land.sh --owner-override REASON): it is appended to reviews/overrides.log with the
user, branch, commit, patch id and reason, and printed; agents never use it.
"""

from __future__ import annotations

import argparse
import datetime
import getpass
import json
import os
import subprocess
import sys
from pathlib import Path

#: The verdict that lets a change land.
PASSING_VERDICT = "OK"
OVERRIDE_LOG = "overrides.log"


def reviews_dir() -> Path:
    root = Path(os.environ.get("NC_DATA_ROOT", Path.home() / "nanocodec-data"))
    return root / "run" / "reviews"


def git(*args: str, stdin: str | None = None) -> str:
    return subprocess.run(["git", *args], input=stdin, check=True, capture_output=True,
                          text=True).stdout.strip()


def change_id(target: str) -> tuple[str, str, str]:
    """(patch id, HEAD commit, HEAD tree) of this branch's change against `target`; the patch
    id is empty when the branch changes nothing."""
    base = git("merge-base", target, "HEAD")
    diff = git("diff", "--binary", "--full-index", "--no-renames", base, "HEAD")
    patch = git("patch-id", "--stable", stdin=diff + "\n").split(" ", 1)[0] if diff else ""
    return patch, git("rev-parse", "HEAD"), git("rev-parse", "HEAD^{tree}")


def record_path(patch: str) -> Path:
    return reviews_dir() / f"{patch}.json"


def record(target: str, reviewer: str, report: Path, verdict: str) -> Path:
    patch, head, tree = change_id(target)
    if not patch:
        raise SystemExit("refused: the branch changes nothing against " + target)
    if not report.is_file():
        raise SystemExit(f"refused: no review report at {report}")
    path = record_path(patch)
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps({
        "patch_id": patch, "commit": head, "tree": tree, "target": target,
        "reviewer": reviewer, "report": str(report.resolve()), "verdict": verdict,
        "date": datetime.datetime.now(datetime.timezone.utc).isoformat(timespec="seconds")},
        indent=1) + "\n")
    return path


def check(target: str) -> str | None:
    """None when an OK review record exists for this change, else why not and what to do."""
    patch, head, tree = change_id(target)
    if not patch:
        return None
    path = record_path(patch)
    found = json.loads(path.read_text()) if path.exists() else None
    if found and found.get("verdict") == PASSING_VERDICT and found.get("patch_id") == patch:
        return None
    state = (f"its review's verdict is {found.get('verdict')!r}, not {PASSING_VERDICT}"
             if found else "no review record exists for this exact change")
    return (f"REFUSED: {state} (patch id {patch}, commit {head[:12]}, tree {tree[:12]}).\n"
            "Owner rule (2026-12-04): every commit is reviewed by Astra before it lands, and any "
            "edit after the review needs a new one.\n"
            "To request a review: send the coordinator the branch, its commit range "
            f"(git log --oneline {target}..HEAD), a short summary and what you verified. When "
            "the reviewer passes it, the record is written with:\n"
            "  python3 tools/dev/review_record.py record --reviewer astra --report REPORT "
            "--verdict OK\n"
            "Owner only: land.sh --owner-override 'REASON' (logged).")


def override(target: str, reason: str) -> str:
    if not reason.strip():
        raise SystemExit("refused: an override needs a reason")
    patch, head, _ = change_id(target)
    line = json.dumps({
        "date": datetime.datetime.now(datetime.timezone.utc).isoformat(timespec="seconds"),
        "user": getpass.getuser(), "branch": git("rev-parse", "--abbrev-ref", "HEAD"),
        "commit": head, "patch_id": patch, "reason": reason})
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
            p.add_argument("--reviewer", required=True)
            p.add_argument("--report", type=Path, required=True)
            p.add_argument("--verdict", required=True)
        if name == "override":
            p.add_argument("--reason", required=True)
    a = ap.parse_args()
    if a.step == "id":
        print(change_id(a.target)[0])
    elif a.step == "record":
        print(record(a.target, a.reviewer, a.report, a.verdict))
    elif a.step == "check":
        why = check(a.target)
        if why:
            print(f"land: {why}", file=sys.stderr)
            return 1
    else:
        print(override(a.target, a.reason))
    return 0


if __name__ == "__main__":
    sys.exit(main())
