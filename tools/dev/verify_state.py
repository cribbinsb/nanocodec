#!/usr/bin/env python3
"""The post-landing verifier's open failures, named down to the failing tests.

    python3 tools/dev/verify_state.py failures [--latest] # one line per open failure
    python3 tools/dev/verify_state.py summary LOG          # the failing tests one log names

`land.sh --verify` lists a failed tests verify in `run/fix-forward` and a failed streams
verify in `run/verify-failed` (each line: head, base, log); a later passing verify clears
them. This reads those lists and each log, and names what failed: Rust tests (`test X ...
FAILED`, `X --- FAILED`), pytest tests (`FAILED tests/...`), and the failed check groups
(`==== rust checks FAILED`). land.sh puts the summary in its alert; the progress check
prints `failures` every pass (owner, 2026-12-04: two VVC round-trip tests failed on main
for 11 hours, listed in fix-forward with nobody alerted).
"""

from __future__ import annotations

import os
import re
import sys
from pathlib import Path

#: Failing-test lines: Rust's libtest (per test and in its summary), pytest's summary.
TEST_PATTERNS = (re.compile(r"^test (\S+) \.\.\. FAILED$", re.M),
                 re.compile(r"^(\S+) --- FAILED$", re.M),
                 re.compile(r"^FAILED (\S+)", re.M))
GROUP_PATTERN = re.compile(r"^==== (\w+) checks FAILED$", re.M)
#: Tests named in one line at most.
NAMED = 6
#: The verifier's failure lists under run/, and what each holds.
LISTS = (("fix-forward", "TESTS"), ("verify-failed", "STREAMS"))


def run_dir() -> Path:
    return Path(os.environ.get("NC_DATA_ROOT", Path.home() / "nanocodec-data")) / "run"


def failing(text: str) -> tuple[list[str], list[str]]:
    """(failing tests, failed check groups) a verify log names, each in first-seen order."""
    tests: dict[str, None] = {}
    for pattern in TEST_PATTERNS:
        for m in pattern.finditer(text):
            tests.setdefault(m.group(1).split("::", 1)[-1] if "/" in m.group(1)
                             else m.group(1), None)
    return list(tests), list(dict.fromkeys(GROUP_PATTERN.findall(text)))


def summary(log: Path) -> str:
    try:
        tests, groups = failing(log.read_text(errors="replace"))
    except OSError:
        return f"(log {log} unreadable)"
    named = ", ".join(tests[:NAMED]) + (f" and {len(tests) - NAMED} more" if len(tests) > NAMED
                                        else "")
    where = f"{', '.join(groups)} checks failed" if groups else "a check failed"
    return f"{where}: {named}" if tests else f"{where} (no test named: read the log)"


def open_failures(run: Path | None = None, latest: bool = False) -> list[str]:
    """One line per failure the verifier has listed and not yet cleared; with `latest`, only
    each list's newest, with how many failing heads it stands for (a progress check's view:
    every head since the last pass is listed until one passes)."""
    run = run or run_dir()
    out = []
    for name, part in LISTS:
        path = run / name
        entries = [line.split()[:3] for line in path.read_text().splitlines()
                   if len(line.split()) >= 3] if path.exists() else []
        shown = entries[-1:] if latest else entries
        for head, base, log in shown:
            more = f" ({len(entries)} failing heads listed)" if latest and len(entries) > 1 else ""
            out.append(f"VERIFY {part} FAILED at {head[:9]} (since {base[:9]}){more}: "
                       f"{summary(Path(log))}; log {log}")
    return out


def main(argv: list[str]) -> int:
    if argv[:1] == ["failures"]:
        lines = open_failures(latest="--latest" in argv)
        print("\n".join(lines) if lines else "verify: no open failures")
        return 1 if lines else 0
    if len(argv) == 2 and argv[0] == "summary":
        print(summary(Path(argv[1])))
        return 0
    print(__doc__, file=sys.stderr)
    return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
