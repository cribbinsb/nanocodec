#!/usr/bin/env python3
"""Every update of run/fix-forward (the verify failures to fix forward), under one lock.

    fix_forward.py add HEAD BASE LOG     append `HEAD BASE LOG`
    fix_forward.py drop PATTERN          remove the lines whose LOG matches PATTERN (re.search)
    fix_forward.py forget LOG            remove the lines whose LOG is exactly LOG

land.sh's tests and streams parts and the nightly scheduler (verify_schedule.Records) run
under different locks of their own, and each rewrote the list: two rewrites at once lost
one's record (review 2026-12-05). They all take run/verify-status.lock for the list.
"""

import fcntl
import os
import re
import sys
from pathlib import Path

RUN = Path(os.environ.get("NC_DATA_ROOT", Path.home() / "nanocodec-data")) / "run"
FIX_FORWARD = RUN / "fix-forward"
#: The lock verify_schedule.Records holds for run/verify-status.json and this list.
LOCK = RUN / "verify-status.lock"


def update(edit) -> None:
    """Apply `edit` (lines -> lines) to the list under the lock, replacing it atomically."""
    RUN.mkdir(parents=True, exist_ok=True)
    with open(LOCK, "a") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        lines = FIX_FORWARD.read_text().splitlines() if FIX_FORWARD.is_file() else []
        kept = edit(lines)
        if kept != lines:
            partial = FIX_FORWARD.with_name(f"fix-forward.{os.getpid()}.partial")
            partial.write_text("".join(f"{line}\n" for line in kept))
            partial.replace(FIX_FORWARD)


def main(argv: list[str]) -> int:
    if len(argv) == 4 and argv[0] == "add":
        update(lambda lines: [*lines, " ".join(argv[1:])])
    elif len(argv) == 2 and argv[0] == "drop":
        pattern = re.compile(argv[1])
        update(lambda lines: [line for line in lines
                              if not pattern.search(line.rsplit(" ", 1)[-1])])
    elif len(argv) == 2 and argv[0] == "forget":
        update(lambda lines: [line for line in lines if line.rsplit(" ", 1)[-1] != argv[1]])
    else:
        sys.exit(__doc__)
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
