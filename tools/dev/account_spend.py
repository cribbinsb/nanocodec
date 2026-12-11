"""The AWS account's stop line and spend so far: one definition for every tool that rents.

Every rented machine is launched through `aws_session.Session` or nc-remote's `start_box`;
both call `check_stop_line` before anything is created, and fleet/devpool size their pools
from the same three figures:

- the stop line (`stop_usd`), read from `account_stop.toml` beside this file at every call,
  so an owner raise is one edit that running drivers pick up (2026-11-29: a driver started
  at $930 refused every launch after the raise to $950 until restarted);
- spent so far (`spent_usd`): the AWS ledger's booked total, which books fleets, sessions
  and the build box (nc-remote's `close_out`) as each machine ends;
- committed spend (`committed_elsewhere`): what live fleets hold for their running boxes,
  which the ledger books only when each ends (2026-11-30: two chips' pools committed twice
  the room until each counted the other's).

Until 2026-12-10 the line was a constant in fleet.py checked by fleet and devpool only: the
other launchers and the build box never checked it, and the constant went stale.
"""

from __future__ import annotations

import fcntl
import json
import os
import re
import time
import tomllib
from pathlib import Path

STOP_FILE = Path(__file__).with_name("account_stop.toml")
LEDGER = Path.home() / "nanocodec-data" / "work" / "aws" / "ledger.md"
SPENT = re.compile(r"\*\*Spent so far: \$([0-9.]+) of")
#: Another driver may be rewriting the ledger the moment it is read.
LEDGER_READ_TRIES = 5
#: Every running fleet's committed spend, one file per fleet ({"pid", "usd"}).
COMMITMENTS = Path.home() / "nanocodec-data" / "run" / "fleet-commitments"
COMMITMENTS_LOCK = "lock"


class StopLineReached(RuntimeError):
    """A launch whose worst case would take the account past its stop line."""


def stop_usd() -> float:
    """The stop line as account_stop.toml now has it."""
    return float(tomllib.loads(STOP_FILE.read_text())["stop_usd"])


def spent_usd() -> float:
    """The ledger's booked total for the whole account (its "Spent so far" line)."""
    for _ in range(LEDGER_READ_TRIES):
        found = SPENT.search(LEDGER.read_text())
        if found:
            return float(found.group(1))
        time.sleep(1)
    raise StopLineReached(f"refused: {LEDGER} has no 'Spent so far' line")


def pid_alive(pid: int) -> bool:
    try:
        os.kill(pid, 0)
    except (ProcessLookupError, ValueError):
        return False
    except PermissionError:
        return True
    return pid > 0


def committed_elsewhere(own: Path | None = None) -> float:
    """The spend live fleets have committed, other than `own`'s file and, with no `own`,
    other than this process's (a fleet's own check already counts its boxes). A file whose
    process has ended is removed. The caller holds the directory's lock when it writes."""
    total = 0.0
    for path in sorted(COMMITMENTS.glob("*.json") if own is None
                       else own.parent.glob("*.json")):
        if path == own:
            continue
        try:
            held = json.loads(path.read_text())
        except (OSError, json.JSONDecodeError):
            continue
        pid = held.get("pid", 0)
        if not pid_alive(pid):
            path.unlink(missing_ok=True)
        elif own is not None or pid != os.getpid():
            total += held.get("usd", 0.0)
    return total


class CommitmentLock:
    """The commitments directory's lock: a check against the others' commitments and the
    write of one's own are one step, so two fleets never both take the last room."""

    def __init__(self, own: Path) -> None:
        self.path = own.parent / COMMITMENTS_LOCK

    def __enter__(self) -> None:
        self.path.parent.mkdir(parents=True, exist_ok=True)
        self.handle = open(self.path, "a")
        fcntl.flock(self.handle, fcntl.LOCK_EX)

    def __exit__(self, *_exc) -> None:
        fcntl.flock(self.handle, fcntl.LOCK_UN)
        self.handle.close()


def record_commitment(own: Path, usd: float) -> None:
    """A fleet's committed spend (`usd`), or no file once it holds none. The caller holds
    the directory's lock."""
    if usd <= 0:
        own.unlink(missing_ok=True)
        return
    partial = own.with_suffix(".part")
    partial.write_text(json.dumps({"pid": os.getpid(), "usd": usd}))
    partial.rename(own)


def check_stop_line(cap_usd: float, what: str) -> None:
    """Refuse a launch whose worst case (`cap_usd`) would take booked spend plus the live
    fleets' commitments past the stop line."""
    line, spent, held = stop_usd(), spent_usd(), committed_elsewhere()
    if spent + held + cap_usd > line:
        raise StopLineReached(
            f"refused: {what} (worst case ${cap_usd:.2f}) would pass the account's stop line "
            f"${line:.2f}: ${spent:.2f} booked, ${held:.2f} held by running fleets "
            f"({STOP_FILE.name} holds the line)")
