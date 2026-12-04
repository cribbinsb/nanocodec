#!/usr/bin/env python3
"""Refuse a candidate that puts whole files back to an older integration version (land.sh).

    python3 tools/dev/land_stale_tree.py <integration-ref>     (in the candidate worktree)

A `git reset --soft <integration>` squash after the integration branch has moved commits
the agent's old tree: every file another agent changed meanwhile goes back to its earlier
content (2026-12-01: twice in a day, once 225 files; land_guard.py, which compares hunks,
timed out on the second and the landing went through unchecked). This check is the cheap,
whole-file half of that guard and always finishes in a second or two: two git calls.

The rule. land.sh runs it after rebasing, so `git diff <integration> HEAD` is exactly what
landing would change. A changed file is stale when its candidate content (blob) is the
content it had just before a recent integration commit C changed it (C's pre-image): the
candidate puts C's change to that file back. Deleting a file C created, and adding back a
file C deleted, are the same case (the empty pre-image). A file the agent also edited has
a new blob and is left to land_guard.py's hunk comparison.

A deliberate revert names C's sha (7+ characters, e.g. `Reverts: <sha>`, written before the
review: the message is part of what is reviewed) in a candidate commit message. Exit 0 if clean, 1 naming
each stale file and the commit it undoes, 2 on a git error.
"""

from __future__ import annotations

import re
import subprocess
import sys

import land_lander  # this directory (the script's own, first on sys.path)

#: How far back the integration history is searched (as land_guard.py's WINDOW_DAYS).
WINDOW_DAYS = 21
#: Git's id of "no file" in --raw output.
NO_BLOB = "0" * 40
#: Shortest sha prefix a commit message may name a reverted commit by.
MIN_SHA_PREFIX = 7


def git(*args: str) -> str:
    return subprocess.run(["git", *args], check=True, capture_output=True, text=True).stdout


def raw_records(text: str):
    """(old blob, new blob, path) of each `--raw -z --no-renames --abbrev=40` record."""
    fields = text.split("\0")
    i = 0
    while i < len(fields):
        field = fields[i]
        if field.startswith(":"):
            _, _, old, new, _ = field[1:].split(" ")
            yield old, new, fields[i + 1]
            i += 2
        else:
            i += 1


def candidate_changes(integration: str) -> dict[str, tuple[str, str]]:
    """path -> (integration blob, candidate blob) of every file landing would change."""
    out = git("diff", "--raw", "-z", "--no-renames", "--abbrev=40", integration, "HEAD")
    return {path: (old, new) for old, new, path in raw_records(out)}


def pre_images(integration: str, paths: set[str]) -> dict[tuple[str, str], tuple[str, str]]:
    """(path, blob) -> (sha, subject) of the newest recent integration commit that changed
    `path` away from `blob`."""
    out = git("log", "--raw", "-z", "--no-renames", "--no-merges", "--abbrev=40",
              f"--since={WINDOW_DAYS} days ago", "--format=%x01%H %s", integration)
    found: dict[tuple[str, str], tuple[str, str]] = {}
    for chunk in out.split("\x01")[1:]:
        header, _, rest = chunk.partition("\0")
        header = header.split("\n", 1)[0]
        sha, _, subject = header.partition(" ")
        for old, _new, path in raw_records(rest.lstrip("\n")):
            if path in paths:
                found.setdefault((path, old), (sha, subject))
    return found


def named_shas(integration: str) -> set[str]:
    """Hex words of the candidate's own commit messages (deliberate reverts name C)."""
    text = git("log", "--format=%B", f"{integration}..HEAD")
    return set(re.findall(rf"\b[0-9a-f]{{{MIN_SHA_PREFIX},40}}\b", text))


def stale_files(integration: str) -> list[tuple[str, str, str]]:
    """(path, sha, subject) of each changed file the candidate puts back to C's pre-image."""
    changes = candidate_changes(integration)
    undone = pre_images(integration, set(changes))
    named = named_shas(integration)
    stale = []
    for path, (current, candidate) in sorted(changes.items()):
        hit = undone.get((path, candidate))
        if hit is None or candidate == current:
            continue
        sha, subject = hit
        if any(sha.startswith(prefix) for prefix in named):
            continue
        stale.append((path, sha, subject))
    return stale


def main() -> int:
    land_lander.guard()  # a pre-gate land.sh stops here (land_lander.py)
    if len(sys.argv) != 2:
        print(__doc__.split("\n\n")[1], file=sys.stderr)
        return 2
    integration = sys.argv[1]
    try:
        stale = stale_files(integration)
    except subprocess.CalledProcessError as error:
        print(f"land_stale_tree: git failed: {error.stderr.strip()}", file=sys.stderr)
        return 2
    if not stale:
        return 0
    print(f"{len(stale)} file(s) would go back to the version before a recent "
          f"{integration} commit (a stale tree):", file=sys.stderr)
    for path, sha, subject in stale:
        print(f"  {path}: undoes {sha[:9]} {subject}", file=sys.stderr)
    print("Fix: rebuild the commit on the current integration head (rebase or cherry-pick "
          f"your own commits onto {integration}; never `git reset --soft` onto a moved "
          "head). A deliberate revert: `Reverts: SHA` in the message, before the review.", file=sys.stderr)
    return 1


if __name__ == "__main__":
    sys.exit(main())
