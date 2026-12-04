#!/usr/bin/env python3
"""Refuse a landing that changes a preset or a parameter default without a priced verdict
(used by land.sh).

    python3 tools/dev/land_priced.py <integration-ref>     (in the candidate worktree)

Why (docs/analysis/front-regression-rca-2026-11-28.md): from 2026-11-24 to 11-28 every
nceval.quick ran without --cpu-summary, a missing dCPU was scored as 0 %, and preset and
default changes that cost up to +28 % CPU on some content landed on quality alone. So a
commit that changes what a preset codes must say how its CPU was charged.

A candidate commit needs one of these lines in its message when it changes a preset file
(crates/nc-encoder/presets/**.toml), a codec DEFAULT_PARAMS entry (a `("name.key", value)`
line) or a registered default (a `name: value, [lo, hi]` line), in a crate's src/backend.rs
or src/params.rs (or a module of either, src/backend/*.rs, src/params/*.rs):

  Priced: <the CPU charge: an aws_cpu_ab summary path, or the --cpu-summary the verdict used>
  Exact: <why the streams are identical: preset_identity or unit tests>

Exit 0 if every candidate commit is clean, 1 listing the commits to fix.
"""

from __future__ import annotations

import re
import subprocess
import sys

import land_lander  # this directory (the script's own, first on sys.path)

PRICED_PREFIX, EXACT_PREFIX = "Priced:", "Exact:"
PRESET_PATH = re.compile(r"^crates/nc-encoder/presets/.+\.toml$")
#: Where codec DEFAULT_PARAMS entries and registered parameter defaults live.
DEFAULTS_PATH = re.compile(r"^crates/[^/]+/src/(backend|params)(/\w+)?\.rs$")
#: A codec DEFAULT_PARAMS entry: ("rate.aq_strength", 0.25),
DEFAULT_ENTRY = re.compile(r'^[+-]\s*\("[a-z0-9_]+\.[a-z0-9_.]+",\s*-?[0-9.]')
#: A registered default (engine or codec): split_override: 1.0, [0.0, 1.0],
REGISTERED_DEFAULT = re.compile(r"^[+-]\s*[a-z0-9_]+: -?[0-9.]+, \[")


def git(*args: str) -> str:
    return subprocess.run(["git", *args], check=True, capture_output=True, text=True).stdout


def changes_defaults(sha: str) -> bool:
    """Whether the commit changes a preset file, a DEFAULT_PARAMS entry or a registered
    default (lines only; a moved or reformatted line counts, which is safe)."""
    for path in git("show", "--format=", "--name-only", sha).split():
        if PRESET_PATH.match(path):
            return True
        if DEFAULTS_PATH.match(path):
            diff = git("show", "--format=", "--unified=0", sha, "--", path)
            if any(DEFAULT_ENTRY.match(line) or REGISTERED_DEFAULT.match(line)
                   for line in diff.splitlines() if not line.startswith(("+++", "---"))):
                return True
    return False


def has_verdict(message: str) -> bool:
    return any(line.strip().startswith((PRICED_PREFIX, EXACT_PREFIX))
               and line.strip().split(":", 1)[1].strip()
               for line in message.splitlines())


def main(argv: list[str]) -> int:
    land_lander.guard()  # a pre-gate land.sh stops here (land_lander.py)
    if len(argv) != 1:
        print(__doc__, file=sys.stderr)
        return 2
    bad = []
    for sha in git("rev-list", "--no-merges", f"{argv[0]}..HEAD").split():
        if changes_defaults(sha) and not has_verdict(git("log", "-1", "--format=%B", sha)):
            bad.append(sha[:9])
    for sha in bad:
        print(f"{sha}: changes a preset or parameter default with no '{PRICED_PREFIX} ...' "
              f"or '{EXACT_PREFIX} ...' line", file=sys.stderr)
    if bad:
        print(f"Fix: charge the change's CPU (nceval.quick --cpu-plan, aws_cpu_ab "
              f"--decision-plan, then --cpu-summary) and write '{PRICED_PREFIX} <summary>', or "
              f"show the streams identical and write '{EXACT_PREFIX} <how>'.", file=sys.stderr)
    return 1 if bad else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
