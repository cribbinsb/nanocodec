#!/usr/bin/env python3
"""The post-landing verifier's open failures, named down to the failing tests.

    python3 tools/dev/verify_state.py failures [--latest] # one line per open failure
    python3 tools/dev/verify_state.py summary LOG          # the failing tests one log names
    python3 tools/dev/verify_state.py streams-verified SHA # exit 0 only if SHA is stream-verified

`land.sh --verify` lists a failed tests verify in `run/fix-forward` and a failed streams
verify in `run/verify-failed` (each line: head, base, log); a later passing verify clears
them. This reads those lists and each log, and names what failed: Rust tests (`test X ...
FAILED`, `X --- FAILED`), pytest tests (`FAILED tests/...`), and the failed check groups
(`==== rust checks FAILED`). land.sh puts the summary in its alert; the progress check
prints `failures` every pass (owner, 2026-12-04: two VVC round-trip tests failed on main
for 11 hours, listed in fix-forward with nobody alerted).

`stream_verified` is the one answer to "did this commit pass stream verification", for
everything that consumes it (release.py's base, verify_schedule.py's hourly record, the
`streams-verified` command): true only if the commit's latest streams verdict is a pass. run/verified-history holds every
verdict in order (`streams SHA DATE` for a pass, `streams-failed SHA DATE` for a fatal one),
so a mismatch on a head that earlier passed with expectations only (the same-head retry
land.sh makes while a realuse expectation is outstanding) takes that pass back everywhere,
and a later clean pass restores it (review astra-review-realuse-in-verify-3-20261205).
Its limit: a pass recorded only outside the history (a verify log kept from before the
history existed, or the head file alone) counts only where the caller passes it in
`passed`. release.py does (its kept logs and the head files); the hourly scheduler asks
about the head land.sh has just verified, whose verdict the history always holds; the
command passes none, so for such a log-only commit it answers no where release.py says yes.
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
#: run/verified-history's verdict words for the streams part (land.sh record_verified).
STREAMS_PASS, STREAMS_FATAL = "streams", "streams-failed"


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


def read_lines(path: Path) -> list[str]:
    """`path`'s lines, or none when it is absent: read without the writer's lock, so a
    verifier may remove it between any check and the read (review 4)."""
    try:
        return path.read_text().splitlines()
    except FileNotFoundError:
        return []


def stream_verdict(commit: str, run: Path | None = None) -> str | None:
    """`commit`'s latest streams verdict (STREAMS_PASS or STREAMS_FATAL; full hashes), or
    None when the history holds none. run/verify-failed names the newest fatal head and is
    removed by any later pass, so a head it names counts as fatal whatever the history says."""
    run = run or run_dir()
    failed = read_lines(run / "verify-failed")
    if failed and failed[0].split()[:1] == [commit]:
        return STREAMS_FATAL
    latest = None
    for line in read_lines(run / "verified-history"):
        words = line.split()
        if len(words) >= 2 and words[1] == commit and words[0] in (STREAMS_PASS, STREAMS_FATAL):
            latest = words[0]
    return latest


def stream_verified(commit: str, run: Path | None = None,
                    passed: frozenset[str] | set[str] = frozenset()) -> bool:
    """Whether `commit` is stream-verified: its latest streams verdict is a pass. `passed`:
    passes a caller found outside the history (release.py's older verify logs), which count
    only when the history holds no verdict for the commit."""
    verdict = stream_verdict(commit, run)
    return verdict == STREAMS_PASS or (verdict is None and commit in passed)


def main(argv: list[str]) -> int:
    if argv[:1] == ["failures"]:
        lines = open_failures(latest="--latest" in argv)
        print("\n".join(lines) if lines else "verify: no open failures")
        return 1 if lines else 0
    if len(argv) == 2 and argv[0] == "streams-verified":
        return 0 if stream_verified(argv[1]) else 1
    if len(argv) == 2 and argv[0] == "summary":
        print(summary(Path(argv[1])))
        return 0
    print(__doc__, file=sys.stderr)
    return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
