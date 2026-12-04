#!/usr/bin/env python3
"""Refuse a landing guard run by a lander that is not the current, review-gated land.sh.

    python3 tools/dev/land_lander.py token      (prints the token land.sh must export)

Why (external review 2026-12-04, 4th): agents ran their own worktree's land.sh. A branch
opened before the review gate landed starts the OLD shell functions; its automatic rebase
rewrites the files on disk, but bash keeps executing the functions it loaded, and the old
version swaps the target with no review check. land.sh now runs the target's copy of itself
(run_target_lander), but a pre-gate copy never does that.

What a pre-gate lander still does, after its rebase, is run its guards from disk:
land_stale_tree.py, land_guard.py and land_priced.py, which are then the target's copies
(unless the candidate edits them). Each calls `guard()` first: run under a land.sh (an
ancestor process whose command line names land.sh) that did not export LANDER_TOKEN, it
refuses, so the old lander stops before its swap. Run directly (tests, an agent by hand),
nothing changes.

The guarantee is therefore: a lander that predates the gate, from a branch made before it,
cannot land unless the candidate itself changes one of those three guard files (then the
candidate's copy runs). Not covered: a lander started before the gate was installed (it runs
the guards on its first attempt only: drain running landings when installing it), and copies
before af40be30e, which only warned on a guard failure. Bumping LANDER_TOKEN (here and in land.sh together) makes every
older gate-aware copy refused the same way. All agents share one account: an agent who
deliberately exports the token defeats it; this stops mistakes, not forgery.
"""

from __future__ import annotations

import os
import sys
from pathlib import Path

#: The value land.sh exports in NC_LAND_LANDER (its LANDER_TOKEN, kept equal).
LANDER_TOKEN = "review-gate-1"
ENV = "NC_LAND_LANDER"
#: Ancestors searched for land.sh (it calls guards directly, in `$(...)` or under `timeout`).
MAX_ANCESTORS = 6


def run_by_land_sh() -> bool:
    """Whether an ancestor process's command line names land.sh (Linux /proc; elsewhere
    False)."""
    pid = os.getppid()
    for _ in range(MAX_ANCESTORS):
        try:
            argv = Path(f"/proc/{pid}/cmdline").read_bytes().split(b"\0")
            stat = Path(f"/proc/{pid}/stat").read_text()
        except OSError:
            return False
        if any(Path(os.fsdecode(arg)).name == "land.sh" for arg in argv if arg):
            return True
        pid = int(stat.rsplit(")", 1)[1].split()[1])  # field 4, after the (comm)
        if pid <= 1:
            return False
    return False


def refusal() -> str | None:
    if os.environ.get(ENV) == LANDER_TOKEN or not run_by_land_sh():
        return None
    return ("land: REFUSED: this land.sh is not the current, review-gated lander (it predates "
            "the review gate, owner rule 2026-12-04, or is an old copy): it would land without "
            "a review check.\nFix: run the target's lander from your worktree, e.g. "
            "~/stuff/cribbinsb/nanocodec/tools/dev/land.sh (the shared checkout's copy; it runs "
            "main's own copy of itself).")


def guard() -> None:
    """Exit 1 with the refusal when run by a stale lander."""
    why = refusal()
    if why:
        print(why, file=sys.stderr)
        sys.exit(1)


if __name__ == "__main__":
    if sys.argv[1:] == ["token"]:
        print(LANDER_TOKEN)
    else:
        sys.exit(__doc__.splitlines()[2].strip())
