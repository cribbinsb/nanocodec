#!/usr/bin/env python3
"""Refuse a landing that silently reverts other agents' work (used by land.sh).

    python3 tools/dev/land_guard.py <integration-ref>     (in the candidate worktree)

2fae95f reverted 55 files: its author squashed with `git reset --soft
<integration>` after the integration branch had moved, so the commit carried
its old tree. The tree was self-consistent, so every check passed. This guard
catches that class of mistake by content, not history (after such a reset
the fork point is the integration head, so history shows nothing):

  for each file the candidate changes relative to the integration head, and
  each recent integration commit C that touched it (WINDOW_DAYS), if C's own
  diff of that file applies forward to the candidate's tree, the candidate
  holds the pre-C content of C's hunks: it undoes C.

A deliberate revert of C must say so: naming C's sha (7+ characters, e.g.
`Reverts: <sha>`) in a candidate commit message lets it pass.

Validated on the real incident: replaying 2fae95f against its parent flags
exactly the 54 files that 6eb3cbd later restored (66 upstream changes); its 7
other changed files were the author's intended changes and pass.

Known limits (each would need a further rule): changes older than
WINDOW_DAYS; changes introduced only in a merge commit's conflict resolution
(merges are skipped); and a reverted hunk the candidate also edits itself (C's
diff then applies to neither tree, so it is not flagged). Additions, deletions,
renames (seen per path as an addition/deletion) and binary files are covered:
`git diff --binary` patches are checked like text ones. Exit 0 if clean, 1 listing the reverted
(file, commit) pairs.
"""

from __future__ import annotations

import os
import subprocess
import sys
import tempfile

WINDOW_DAYS = 21


def git(*args: str, check: bool = True, stdin: str | None = None) -> str:
    return subprocess.run(["git", *args], input=stdin, capture_output=True, text=True,
                          check=check).stdout


def changed_files(base: str) -> list[str]:
    return [f for f in git("diff", "--name-only", base, "HEAD").splitlines() if f]


def candidate_messages(base: str) -> str:
    return git("log", "--format=%B", f"{base}..HEAD")


def upstream_commits(base: str, path: str) -> list[str]:
    """Recent non-merge commits on the integration branch that touched `path`."""
    return git("log", "--no-merges", "--format=%H", f"--since={WINDOW_DAYS}.days",
               base, "--", path).split()


def applies(patch: str, tree: str) -> bool:
    """Whether `patch` applies forward to `tree` (checked in a throwaway index)."""
    with tempfile.NamedTemporaryFile(prefix="land-guard-index-") as index:
        env = {**os.environ, "GIT_INDEX_FILE": index.name}
        subprocess.run(["git", "read-tree", tree], env=env, check=True, capture_output=True)
        return subprocess.run(["git", "apply", "--cached", "--check", "-"], input=patch,
                              env=env, capture_output=True, text=True).returncode == 0


def undoes(commit: str, path: str, base: str) -> bool:
    """True if the candidate holds the pre-`commit` content of its hunks in `path`.

    `commit`'s change must still be present on the integration head (it does
    not apply there), so a change upstream itself later reverted never counts.
    """
    patch = git("diff", "--binary", f"{commit}^", commit, "--", path, check=False)
    if not patch.strip():
        return False
    return applies(patch, "HEAD") and not applies(patch, base)


def reverted_pairs(base: str) -> list[tuple[str, str]]:
    messages = candidate_messages(base)
    pairs = []
    for path in changed_files(base):
        for commit in upstream_commits(base, path):
            if commit[:7] in messages:
                continue  # an announced revert names the commit
            if undoes(commit, path, base):
                pairs.append((path, commit))
    return pairs


def main() -> int:
    if len(sys.argv) != 2:
        print(__doc__)
        return 2
    base = sys.argv[1]
    files = changed_files(base)
    print(f"== candidate changes {len(files)} file(s) vs {base}:")
    print(git("diff", "--stat", base, "HEAD"), end="")
    pairs = reverted_pairs(base)
    if not pairs:
        return 0
    print(f"\nland: REFUSED: the candidate undoes {len(pairs)} upstream change(s) "
          f"on {base} (a stale tree, e.g. after `git reset --soft`):", file=sys.stderr)
    for path, commit in pairs:
        subject = git("log", "-1", "--format=%h %s", commit).strip()
        print(f"  {path}: reverts {subject}", file=sys.stderr)
    print("Rebuild the commit on the current tree (cherry-pick your own changes onto it); "
          "for a deliberate revert, name the commit (`Reverts: <sha>`) in the message.",
          file=sys.stderr)
    return 1


if __name__ == "__main__":
    sys.exit(main())
