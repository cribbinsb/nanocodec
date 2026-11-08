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
exactly the 54 files that 6eb3cbd later restored; its 7 other changed files
were the author's intended changes and pass. An append next to an upstream
append (realuse2's false positive) passes.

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
from dataclasses import dataclass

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


@dataclass(frozen=True)
class Hunk:
    old: str  # context and removed lines
    new: str  # context and added lines
    at_start: bool  # no leading context: anchored at the start of the file
    at_end: bool  # no trailing context: anchored at the end of the file


def hunks(patch: str) -> list[Hunk]:
    """The hunks of a unified diff, as before/after text with their anchoring."""
    result, body = [], None

    def close():
        if body:
            changed = [i for i, line in enumerate(body) if line[0] in "+-"]
            result.append(Hunk(
                old="\n".join(line[1:] for line in body if line[0] in " -"),
                new="\n".join(line[1:] for line in body if line[0] in " +"),
                at_start=bool(changed) and changed[0] == 0,
                at_end=bool(changed) and changed[-1] == len(body) - 1))
    for line in patch.splitlines():
        if line.startswith("@@"):
            close()
            body = []
        elif body is not None and line[:1] in (" ", "-", "+"):
            body.append(line)
    close()
    return result


def file_text(tree: str, path: str) -> str:
    return git("show", f"{tree}:{path}", check=False)


def contains(text: str, block: str, at_start: bool = False, at_end: bool = False) -> bool:
    """Whether `block` appears in `text` as whole lines (optionally at its start/end)."""
    if not block:
        return not text.strip() if (at_start and at_end) else True
    lines, wanted = text.rstrip("\n").split("\n"), block.split("\n")
    if at_end:
        return lines[-len(wanted):] == wanted and (not at_start or len(lines) == len(wanted))
    if at_start:
        return lines[:len(wanted)] == wanted
    return f"\n{block}\n" in f"\n{text}\n"


def hunk_undone(hunk: Hunk, candidate: str, base: str) -> bool:
    """The candidate has the hunk's before-text where its after-text belongs; base has the after.

    The before-text is matched with the hunk's anchoring: an addition at the end
    of the file is undone only if the candidate again ends with its leading
    context, so editing or appending after upstream-added lines is not a revert.
    """
    if not hunk.new.strip():  # a pure deletion: undone if the deleted text is back
        return (bool(hunk.old.strip()) and contains(candidate, hunk.old)
                and not contains(base, hunk.old))
    return (contains(base, hunk.new) and not contains(candidate, hunk.new)
            and contains(candidate, hunk.old, hunk.at_start, hunk.at_end))


def ends_with_context(hunk: list[str]) -> bool:
    """Whether a hunk's last diff line (ignoring '\\ No newline' notes) is context."""
    lines = [line for line in hunk[1:] if not line.startswith("\\")]
    return bool(lines) and lines[-1].startswith(" ")


def anchored_hunks(patch: str) -> str:
    """The patch without hunks that end in an addition or removal (no trailing context).

    git apply anchors such hunks at the end of the file, so an append next to
    an upstream append would make the upstream hunk "apply" again.
    """
    lines = patch.splitlines(keepends=True)
    head, body, current = [], [], []
    for line in lines:
        if line.startswith("@@"):
            if current:
                body.append(current)
            current = [line]
        elif current:
            current.append(line)
        else:
            head.append(line)
    if current:
        body.append(current)
    kept = [hunk for hunk in body if ends_with_context(hunk)]
    return "".join(head) + "".join(line for hunk in kept for line in hunk) if kept else ""


def undoes(commit: str, path: str, base: str) -> bool:
    """True if the candidate holds pre-`commit` content of a hunk in `path`.

    Two tests, either suffices, and `commit`'s change must still be present on
    the integration head (a change upstream later reverted never counts):
      - by content: the candidate has a hunk's before-text and lacks its
        after-text, while the integration head has the after-text;
      - by `git apply`, for hunks with trailing context only: the hunk applies
        forward to the candidate but not to the integration head. This catches
        a tree that is stale by several commits (its text predates even the
        hunk's before-text). Hunks without trailing context are left to the
        content test: anchored at end of file, an append next to an upstream
        append would make them "apply" again (a false positive, realuse2).
    Binary patches use `git apply` as a whole.
    """
    patch = git("diff", f"{commit}^", commit, "--", path, check=False)
    if not patch.strip():
        return False
    if "Binary files" in patch or "GIT binary patch" in patch:
        binary = git("diff", "--binary", f"{commit}^", commit, "--", path, check=False)
        return applies(binary, "HEAD") and not applies(binary, base)
    candidate, at_base = file_text("HEAD", path), file_text(base, path)
    if any(hunk_undone(hunk, candidate, at_base) for hunk in hunks(patch)):
        return True
    anchored = anchored_hunks(patch)
    return bool(anchored) and applies(anchored, "HEAD") and not applies(anchored, base)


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
