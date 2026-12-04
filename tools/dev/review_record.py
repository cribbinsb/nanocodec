#!/usr/bin/env python3
"""Review records: land.sh lands a change only with the designated reviewer's LAND for it.

    python3 tools/dev/review_record.py record   --report REPORT [--target main]
    python3 tools/dev/review_record.py check    [--target main] [--head SHA] [--generated SHA
                                                 --generated-copy OUTPUT=SOURCE...]
    python3 tools/dev/review_record.py override --reason TEXT [--target main] [--head SHA] ...
    python3 tools/dev/review_record.py id       [--target main] [--head SHA] ...

Owner rule, 2026-12-04: every commit is reviewed (by Astra) before it lands. Run in the
branch's worktree; `--head` (default HEAD) is the exact commit judged.

**A commit's identity** is the SHA-256 of its whole message (raw bytes: every trailer the
landing guards read, `Reverts:`, `Priced:`, `Exact:`, ..., is part of it) and its diff against
its parent, byte for byte (`git diff --binary --full-index`: whitespace and blob ids
included). **The change's identity** is the SHA-256 of its commits' identities, in order, from
the merge base with the target to the head. A merge commit in that range is refused (its
side history would be outside the per-parent diffs). Any edit to any commit's content or
message needs a new review. What survives an unrelated rebase: the target only moved forward
(the reviewed base is an ancestor of the landing base) and every commit's identity is
unchanged, i.e. upstream touched other files; a rebase over changes to the same files (new
context, line numbers or blob ids) needs a new review. `--generated SHA` leaves out the one
commit land.sh itself made on top (the usage pages' regenerated examples): it must be the
head, have one parent, and touch only declared copies (`--generated-copy OUTPUT=SOURCE`,
from `python3 -m nceval.site --outputs`), each byte-identical to its source in the candidate.

**The report** is a file `REVIEWER_DIR/astra-review-*.md` whose first three lines (then a
blank line or the end) the reviewer writes exactly as, in this order:

    LAND                                  (or FIX FIRST, or DO NOT LAND)
    Reviewed: <base sha>..<head sha>      (both in full, 40 hex digits)
    Target: <branch>

The verdict is read from the report, never given by the caller; a commit mentioned anywhere
else in the report (a comparison, a quote) is ignored. **record** accepts it only when its
base, head and target are exactly the branch's merge base, HEAD and `--target`, and writes
`<data root>/run/reviews/<identity>.json`: the target, base, reviewed head, each commit with
its identity, the report's path and SHA-256 and the verdict.

**check** passes only when, for the candidate: a record exists for its exact identity, for
the same target, from a base the landing base descends from, with the same commit identities
in the same order; the report is still the designated reviewer's, unchanged (same SHA-256: an
edited, withdrawn or deleted report fails), its header still names that head and target, and
both say LAND. land.sh runs it with the TARGET's copy of this file (a candidate cannot change
its own gate), early and again on the literal commit it then swaps onto the target.

**override** is the owner's bypass (`land.sh --owner-override REASON`): it asks on the
controlling terminal for the change's identity to be typed back, so it cannot run from a
job without a terminal (every agent's), and logs the identity, head, user and reason to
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
import re
import subprocess
import sys
from dataclasses import dataclass
from pathlib import Path

REVIEWER = "astra"
REPORT_PREFIX = "astra-review-"
REPORT_SUFFIX = ".md"
#: The verdicts a report's first line may hold; only the first lets a change land.
LANDING_VERDICT = "LAND"
VERDICTS = (LANDING_VERDICT, "FIX FIRST", "DO NOT LAND")
REVIEWED_FIELD = re.compile(r"Reviewed: ([0-9a-f]{40})\.\.([0-9a-f]{40})")
TARGET_FIELD = re.compile(r"Target: (\S+)")
#: Hex digits of a commit shown in messages.
SHOWN_DIGITS = 9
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


def is_ancestor(old: str, new: str) -> bool:
    return subprocess.run(["git", "merge-base", "--is-ancestor", old, new],
                          capture_output=True).returncode == 0


@dataclass
class Change:
    identity: str  # empty when there is no commit
    commits: list[str]  # oldest first
    commit_identities: list[str]
    base: str
    head: str


def commit_identity(commit: str) -> str:
    """SHA-256 of the commit's raw message and its byte diff against its one parent."""
    raw = git("cat-file", "commit", commit)
    message = raw.split(b"\n\n", 1)[1] if b"\n\n" in raw else b""
    digest = hashlib.sha256(b"\x00message\x00" + message + b"\x00diff\x00")
    digest.update(git("diff", "--binary", "--full-index", "--no-renames", "--no-color",
                      f"{commit}^1", commit))
    return digest.hexdigest()


def blob(rev: str, path: str) -> str | None:
    """`path`'s tree entry at `rev` (file mode and blob id), or None when it has none."""
    found = subprocess.run(["git", "ls-tree", "--full-tree", rev, "--", path],
                           capture_output=True, text=True)
    entry = found.stdout.split("\t", 1)[0].split()
    return f"{entry[0]} {entry[2]}" if found.returncode == 0 and len(entry) == 3 else None


def generated_commit_ok(commit: str, head: str, copies: list[str]) -> str | None:
    """Why `commit` is not land.sh's own regeneration commit on `head`, or None. `copies` are
    `OUTPUT=SOURCE` pairs: each file the commit touches must be a declared OUTPUT whose content
    and file mode are exactly its SOURCE's in the reviewed candidate (the commit's parent)."""
    shown = commit[:SHOWN_DIGITS]
    if commit != head:
        return f"the generated commit {shown} is not the head"
    if len(text("rev-list", "--parents", "-n1", commit).split()) != 2:
        return f"the generated commit {shown} does not have exactly one parent"
    sources = dict(copy.split("=", 1) for copy in copies if "=" in copy)
    if not sources:
        return "a generated commit needs its declared copies (--generated-copy OUTPUT=SOURCE)"
    for path in text("diff", "--name-only", "--no-renames", f"{commit}^1", commit).splitlines():
        if path not in sources:
            return f"the generated commit {shown} touches {path}, not a declared copy"
        made, source = blob(commit, path), blob(f"{commit}^1", sources[path])
        if made is None or made != source:
            return (f"the generated commit {shown}'s {path} is not a copy of the candidate's "
                    f"{sources[path]}")
    return None


def identity(target: str, head: str = "HEAD", generated: str | None = None,
             generated_copies: list[str] | None = None) -> Change:
    """The change from the merge base of `target` and `head` to `head`."""
    head = text("rev-parse", "--verify", f"{head}^{{commit}}")
    base = text("merge-base", target, head)
    commits = text("rev-list", "--reverse", "--topo-order", f"{base}..{head}").split()
    merges = text("rev-list", "--merges", f"{base}..{head}").split()
    if merges:
        raise SystemExit(f"refused: the change holds merge commit(s) "
                         f"{', '.join(m[:SHOWN_DIGITS] for m in merges)}: rebase it onto "
                         f"{target} as a linear series (a merge's side history is not reviewable "
                         "as per-commit diffs)")
    if generated:
        why = generated_commit_ok(text("rev-parse", "--verify", generated), head,
                                  generated_copies or [])
        if why:
            raise SystemExit(f"refused: {why}")
        commits = commits[:-1]
    identities = [commit_identity(c) for c in commits]
    digest = hashlib.sha256()
    for one in identities:
        digest.update(b"\x00commit\x00" + one.encode())
    return Change(digest.hexdigest() if commits else "", commits, identities, base,
                  commits[-1] if commits else base)


@dataclass
class Report:
    verdict: str
    base: str
    head: str
    target: str


def designated(report: Path) -> str | None:
    """Why `report` is not a report of the designated reviewer, or None."""
    if (report.parent != reviewer_dir().resolve() or not report.name.startswith(REPORT_PREFIX)
            or report.suffix != REPORT_SUFFIX):
        return (f"{report} is not a report of the designated reviewer "
                f"({reviewer_dir()}/{REPORT_PREFIX}*{REPORT_SUFFIX})")
    if not report.is_file():
        return f"no review report at {report}"
    return None


def read_report(report: Path) -> Report:
    """The report's header, exactly three lines in this order: the verdict, `Reviewed:
    BASE..HEAD` (full SHAs), `Target: BRANCH`; then a blank line or the end."""
    lines = report.read_text(errors="replace").splitlines()
    if not lines:
        raise SystemExit(f"refused: {report} is empty")
    if lines[0] not in VERDICTS:
        raise SystemExit(f"refused: {report}'s first line is {lines[0]!r}, not a verdict "
                         f"({', '.join(VERDICTS)})")
    reviewed = REVIEWED_FIELD.fullmatch(lines[1]) if len(lines) > 1 else None
    target = TARGET_FIELD.fullmatch(lines[2]) if len(lines) > 2 else None
    if not reviewed or not target or (len(lines) > 3 and lines[3].strip()):
        raise SystemExit(f"refused: {report.name}'s header must be exactly three lines: the "
                         "verdict, `Reviewed: <base sha>..<head sha>` (full SHAs), "
                         "`Target: <branch>`, then a blank line")
    return Report(lines[0], reviewed[1], reviewed[2], target[1])


def sha256(path: Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


def record_path(change: str) -> Path:
    return reviews_dir() / f"{change}.json"


def record(target: str, report: Path) -> Path:
    report = report.resolve()
    why = designated(report)
    if why:
        raise SystemExit(f"refused: {why}")
    said = read_report(report)
    change = identity(target)
    if not change.identity:
        raise SystemExit(f"refused: the branch has no commit over {target}")
    for field, theirs, ours in (("head", said.head, change.head),
                                ("base", said.base, change.base),
                                ("target", said.target, target)):
        if theirs != ours:
            raise SystemExit(f"refused: {report.name} reviewed {field} {theirs}, but this "
                             f"branch's {field} is {ours}: it reviewed something else")
    path = record_path(change.identity)
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps({
        "identity": change.identity, "target": target, "base": change.base,
        "reviewed_commit": change.head,
        "commits": [{"commit": c, "identity": i}
                    for c, i in zip(change.commits, change.commit_identities)],
        "reviewer": REVIEWER, "report": str(report), "report_sha256": sha256(report),
        "verdict": said.verdict,
        "date": datetime.datetime.now(datetime.timezone.utc).isoformat(timespec="seconds")},
        indent=1) + "\n")
    return path


def refusal(found: dict | None, change: Change, target: str) -> str | None:
    """Why the record `found` does not let `change` land on `target`, or None."""
    if found is None:
        return "no review record exists for this exact change"
    if found.get("identity") != change.identity:
        return "its record names another change"
    if found.get("target") != target:
        return f"it was reviewed for target {found.get('target')!r}, not {target!r}"
    if not is_ancestor(found.get("base", ""), change.base):
        return (f"its reviewed base {found.get('base', '')[:SHOWN_DIGITS]} is not an ancestor "
                f"of the landing base {change.base[:SHOWN_DIGITS]}")
    if [c.get("identity") for c in found.get("commits", [])] != change.commit_identities:
        return "its reviewed commit list differs from the candidate's"
    report = Path(found.get("report", ""))
    why = designated(report)
    if why:
        return f"its review report is unusable: {why}"
    if sha256(report) != found.get("report_sha256"):
        return f"its review report {report.name} changed since it was recorded (withdrawn?)"
    said = read_report(report)
    if (said.head, said.target) != (found.get("reviewed_commit"), target):
        return f"its review report {report.name} no longer names the reviewed head and target"
    if found.get("verdict") != LANDING_VERDICT or said.verdict != LANDING_VERDICT:
        return f"its review's verdict is {said.verdict!r}, not {LANDING_VERDICT}"
    return None


def check(target: str, head: str = "HEAD", generated: str | None = None,
          generated_copies: list[str] | None = None) -> str | None:
    """None when the designated reviewer's LAND stands for this exact change, else why not and
    what to do."""
    change = identity(target, head, generated, generated_copies)
    if not change.identity:
        return None
    path = record_path(change.identity)
    why = refusal(json.loads(path.read_text()) if path.exists() else None, change, target)
    if why is None:
        return None
    return (f"REFUSED: {why} (identity {change.identity[:16]}, {len(change.commits)} commits, "
            f"head {change.head[:SHOWN_DIGITS]}).\n"
            "Owner rule (2026-12-04): every commit is reviewed by Astra before it lands; any "
            "edit after the review (message included) needs a new one.\n"
            "To request a review: send the coordinator the branch, its commit range "
            f"(git log --oneline {target}..HEAD), a short summary and what you verified. "
            "Astra's report starts with its verdict, `Reviewed: <base sha>..<head sha>` and "
            f"`Target: {target}`. When it says LAND, record it with:\n"
            "  python3 tools/dev/review_record.py record --report "
            f"{reviewer_dir()}/{REPORT_PREFIX}<name>{REPORT_SUFFIX}\n"
            "Owner only, at a terminal: land.sh --owner-override 'REASON' (logged).")


def override(target: str, reason: str, head: str = "HEAD", generated: str | None = None,
             generated_copies: list[str] | None = None) -> str:
    """The owner's bypass for this exact change, confirmed on the controlling terminal."""
    if not reason.strip():
        raise SystemExit("refused: an override needs a reason")
    change = identity(target, head, generated, generated_copies)
    try:  # read and write apart: a terminal opened "r+" in text mode is not seekable
        tty_in, tty_out = open("/dev/tty"), open("/dev/tty", "w")
    except OSError:
        raise SystemExit("refused: an owner override is confirmed at a terminal, and this "
                         "process has none") from None
    with tty_in, tty_out:
        tty_out.write(f"OWNER OVERRIDE of the review rule for {len(change.commits)} commits, "
                      f"identity {change.identity[:OVERRIDE_DIGITS]}.\n"
                      "Type the identity shown to confirm: ")
        tty_out.flush()
        typed = tty_in.readline().strip()
    if not change.identity or typed != change.identity[:OVERRIDE_DIGITS]:
        raise SystemExit("refused: the override was not confirmed")
    line = json.dumps({
        "date": datetime.datetime.now(datetime.timezone.utc).isoformat(timespec="seconds"),
        "user": getpass.getuser(), "branch": text("rev-parse", "--abbrev-ref", "HEAD"),
        "head": change.head, "identity": change.identity, "reason": reason})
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
            p.add_argument("--head", default="HEAD", help="the exact commit judged")
            p.add_argument("--generated", help="the commit land.sh made on top (the head)")
            p.add_argument("--generated-copy", action="append", default=[],
                           metavar="OUTPUT=SOURCE",
                           help="a file the generated commit may write, as a copy of SOURCE "
                                "(repeatable)")
        if name == "override":
            p.add_argument("--reason", required=True)
    a = ap.parse_args()
    if a.step == "record":
        print(record(a.target, a.report))
        return 0
    common = (a.target, a.head, a.generated, a.generated_copy)
    if a.step == "id":
        print(identity(*common).identity)
    elif a.step == "check":
        why = check(*common)
        if why:
            print(f"land: {why}", file=sys.stderr)
            return 1
    else:
        print(override(a.target, a.reason, a.head, a.generated, a.generated_copy))
    return 0


if __name__ == "__main__":
    sys.exit(main())
