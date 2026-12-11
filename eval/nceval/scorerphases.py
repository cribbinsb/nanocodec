"""Where a local scoring turn's time goes: each phase of a pool_ab chunk and of the localscore
pass it runs (waiting for a turn, staging references, planning, linking streams, waiting for
memory and places, staging clips, scoring, merging) is appended as one JSON line to the PC's
phase log, so the time a turn holds the scorer while the GPU has nothing of it can be read off
(coordinator, 2026-12-11: the GPU idled under 40 % while every turn was held).

Standard library only."""

from __future__ import annotations

import json
import os
import time
from contextlib import contextmanager
from pathlib import Path

#: The machine-wide phase log (one line a phase; trimmed past LOG_MAX_BYTES to its last half).
LOG = Path(os.environ.get("NC_DATA_ROOT", Path.home() / "nanocodec-data")) / "run" / \
    "scorer-phases.jsonl"
LOG_MAX_BYTES = 8 << 20


def record(phase: str, start: float, end: float, **context) -> None:
    """One phase of this process: unix start and end, and any context (tag, run, streams)."""
    line = json.dumps({"phase": phase, "start": round(start, 3), "end": round(end, 3),
                       "seconds": round(end - start, 3), "pid": os.getpid(), **context})
    try:
        LOG.parent.mkdir(parents=True, exist_ok=True)
        fd = os.open(LOG, os.O_WRONLY | os.O_APPEND | os.O_CREAT, 0o644)
        try:
            os.write(fd, (line + "\n").encode())
            size = os.fstat(fd).st_size
        finally:
            os.close(fd)
        if size > LOG_MAX_BYTES:
            text = LOG.read_text()
            LOG.write_text(text[len(text) // 2:].split("\n", 1)[-1])
    except OSError:
        pass  # the log is diagnostics: never a reason to fail a pass


@contextmanager
def phase(name: str, **context):
    """Times the block as phase `name`."""
    start = time.time()
    try:
        yield
    finally:
        record(name, start, time.time(), **context)
