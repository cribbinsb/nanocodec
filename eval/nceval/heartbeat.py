"""Job heartbeats and alerts: the one mechanism every long-running tool reports through.

Owner, 2026-11-28 (must fix): silent failures stopped work for an hour at a time until
someone noticed (a driver that skipped 282 jobs and said "settled", a verifier failing on a
missing corpus for three days, scoring refused by the disk floor while its batches just
stopped, logs quiet for 60 min). So every long-running job writes a heartbeat, and one
watchdog (tools/dev/watchdog.py, a systemd user timer) reads them all:

  - **Heartbeat** (`Heartbeat`): one JSON file per job under HEARTBEAT_DIR
    (`<job>-<pid>.json`): planned and done items, state (running / waiting / done /
    failed), the last progress time, what it waits on and since when. A thread rewrites
    it every BEAT_SECONDS, so a live job's file is never older than that even while it
    makes no progress; progress is the separate `last_progress` time.
  - **Done means every planned item has a result**: `finish()` with fewer results
    (done + accounted skips) than planned is a failure, never a quiet pass.
  - **Alert** (`alert`): a line in ALERTS_FILE (the coordinator reads it), and the
    user journal (`logger -t nanocodec-alert`): no window ever pops up on the PC.

A process's tools share one heartbeat (`current()`): the realuse Runner counts its points
on it, the GPU path its waits, whatever the entry point.
"""

from __future__ import annotations

import json
import os
import socket
import subprocess
import sys
import threading
import time
from pathlib import Path

#: Where heartbeats and alerts live (NC_HEARTBEAT_DIR overrides, e.g. on a box or in tests).
HEARTBEAT_DIR_ENV = "NC_HEARTBEAT_DIR"
ALERTS_NAME = "alerts.log"
#: A live job's file is rewritten at least this often (owner: at least every 2 min).
BEAT_SECONDS = 60
#: The journal tag alerts carry (`journalctl --user -t nanocodec-alert`).
JOURNAL_TAG = "nanocodec-alert"

RUNNING, WAITING, DONE, FAILED = "running", "waiting", "done", "failed"


def heartbeat_dir() -> Path:
    value = os.environ.get(HEARTBEAT_DIR_ENV)
    if value:
        return Path(value)
    root = Path(os.environ.get("NC_DATA_ROOT", Path.home() / "nanocodec-data"))
    return root / "run" / "heartbeats"


def alerts_file() -> Path:
    return heartbeat_dir() / ALERTS_NAME


def alert(source: str, message: str) -> None:
    """One loud line: stderr, ALERTS_FILE and the user journal (best effort, never raises)."""
    line = f"{time.strftime('%Y-%m-%dT%H:%M:%S')} ALERT {source}: {message}"
    print(line, file=sys.stderr, flush=True)
    try:
        path = alerts_file()
        path.parent.mkdir(parents=True, exist_ok=True)
        with path.open("a") as out:
            out.write(line + "\n")
    except OSError:
        pass
    alert_journal(f"{source}: {message}")


def alert_journal(line: str) -> None:
    """The line in the user journal (`journalctl --user -t JOURNAL_TAG`); best effort."""
    try:
        subprocess.run(["logger", "-t", JOURNAL_TAG, line], capture_output=True, timeout=10)
    except (OSError, subprocess.SubprocessError):
        pass


class IncompleteRun(SystemExit):
    """A job ended with fewer results than planned: it exits non-zero with the reason."""

    def __init__(self, reason: str):
        print(f"FAILED: {reason}", file=sys.stderr, flush=True)
        super().__init__(f"FAILED: {reason}")


class Heartbeat:
    """One job's heartbeat file (module doc). Thread-safe."""

    def __init__(self, job: str, planned: int = 0, directory: Path | None = None,
                 clock=time.time, beat_seconds: float | None = BEAT_SECONDS):
        """`beat_seconds` None: no background thread (tests write by hand)."""
        self.job, self._clock = job, clock
        safe = "".join(c if c.isalnum() or c in "-_." else "_" for c in job)[:80]
        now = clock()
        # pid and start: a recycled pid never overwrites an earlier job's record
        self.path = (directory or heartbeat_dir()) / f"{safe}-{os.getpid()}-{int(now)}.json"
        self._lock = threading.Lock()
        self._state = {"job": job, "pid": os.getpid(), "host": socket.gethostname(),
                       "cmd": " ".join(sys.argv)[:300], "started": now, "updated": now,
                       "last_progress": now, "planned": planned, "done": 0, "skipped": 0,
                       "state": RUNNING, "detail": "", "waiting_on": None,
                       "waiting_since": None, "expected_seconds": None, "reason": None}
        self._stop = threading.Event()
        self._write()
        if beat_seconds:
            threading.Thread(target=self._beat, args=(beat_seconds,), daemon=True).start()

    # --- what a tool calls -------------------------------------------------------------

    def plan(self, more: int) -> None:
        """`more` items are now planned (a stage's points, a batch's jobs)."""
        with self._lock:
            self._state["planned"] += more
            self._write()

    def progress(self, count: int = 1, detail: str | None = None) -> None:
        """`count` planned items have their result."""
        with self._lock:
            self._state["done"] += count
            self._state["last_progress"] = self._clock()
            if detail is not None:
                self._state["detail"] = detail[:200]
            self._write()

    def skip(self, count: int, reason: str) -> None:
        """`count` planned items will have no result, for a stated reason (an early stop,
        an encoder refusal): accounted, so not a silent gap."""
        with self._lock:
            self._state["skipped"] += count
            self._state["last_progress"] = self._clock()
            self._state["detail"] = f"skipped {count}: {reason}"[:200]
            self._write()

    def waiting(self, what: str | None, expected_seconds: float | None = None) -> None:
        """Waiting on `what` (a box, a build, a scoring place); None: running again. The
        watchdog flags a wait over its threshold, or over 1.5 x `expected_seconds` when the
        tool states what the wait should take (an encode round's planned minutes), as a
        failure."""
        with self._lock:
            if what is None:
                self._state.update(state=RUNNING, waiting_on=None, waiting_since=None,
                                   expected_seconds=None, last_progress=self._clock())
            elif self._state["waiting_on"] != what:
                self._state.update(state=WAITING, waiting_on=what[:200],
                                   waiting_since=self._clock(),
                                   expected_seconds=expected_seconds)
            self._write()

    def fail(self, reason: str) -> None:
        """The job cannot go on: state failed, and an alert."""
        with self._lock:
            self._state.update(state=FAILED, reason=reason[:500])
            self._write()
        self._stop.set()
        alert(self.job, reason)

    def finish(self) -> None:
        """Done, only if every planned item has a result or an accounted skip; otherwise
        failed (alerted) and IncompleteRun is raised."""
        with self._lock:
            missing = self._state["planned"] - self._state["done"] - self._state["skipped"]
        if missing > 0:
            reason = (f"ended with {self._state['done']} results of {self._state['planned']} "
                      f"planned ({self._state['skipped']} skipped with a reason, {missing} "
                      f"missing)")
            self.fail(reason)
            raise IncompleteRun(f"{self.job}: {reason}")
        with self._lock:
            self._state.update(state=DONE, waiting_on=None, waiting_since=None)
            self._write()
        self._stop.set()

    def snapshot(self) -> dict:
        with self._lock:
            return dict(self._state)

    # --- as a context manager: an exception is a failure -------------------------------

    def __enter__(self) -> "Heartbeat":
        return self

    def __exit__(self, kind, value, _tb) -> None:
        if kind is None:
            self.finish()
        elif self._state["state"] != FAILED:
            if isinstance(value, SystemExit) and value.code in (0, None):
                self.finish()
            else:
                self.fail(f"{kind.__name__}: {value}"[:500])

    # --- internals ---------------------------------------------------------------------

    def _beat(self, seconds: float) -> None:
        while not self._stop.wait(seconds):
            with self._lock:
                self._write()

    def _write(self) -> None:
        """The file, atomically (lock held)."""
        self._state["updated"] = self._clock()
        try:
            self.path.parent.mkdir(parents=True, exist_ok=True)
            partial = self.path.with_name(f".{self.path.name}.partial")
            partial.write_text(json.dumps(self._state))
            partial.rename(self.path)
        except OSError:
            pass  # a heartbeat must never stop the job it reports on


_CURRENT: Heartbeat | None = None
_CURRENT_LOCK = threading.Lock()


def current(job: str | None = None) -> Heartbeat:
    """The process's heartbeat, made on first use (named `job`, else the command: the
    module or script and its subcommand)."""
    global _CURRENT
    with _CURRENT_LOCK:
        if _CURRENT is None:
            _CURRENT = Heartbeat(job or default_job_name())
        return _CURRENT


def default_job_name() -> str:
    argv = sys.argv
    name = Path(argv[0]).stem if argv and argv[0] not in ("-m", "-c", "") else "python"
    main = sys.modules.get("__main__")
    spec = getattr(main, "__spec__", None)
    if spec is not None and spec.name:
        name = spec.name.removesuffix(".__main__")
    sub = next((a for a in argv[1:2] if a and not a.startswith("-")), "")
    return f"{name}-{sub}" if sub else name


def main(argv: list[str]) -> int:
    """For shell tools:

        python3 -m nceval.heartbeat alert SOURCE MESSAGE...
        python3 -m nceval.heartbeat run JOB -- COMMAND...   # COMMAND under a heartbeat:
            # alive while it runs, failed (alerted) when it exits non-zero
    """
    if len(argv) >= 3 and argv[0] == "alert":
        alert(argv[1], " ".join(argv[2:]))
        return 0
    if len(argv) >= 4 and argv[0] == "run" and argv[2] == "--":
        beat = Heartbeat(argv[1])
        status = subprocess.call(argv[3:])
        if status:
            beat.fail(f"exit status {status}: {' '.join(argv[3:])[:200]}")
        else:
            beat.finish()
        return status
    print(main.__doc__, file=sys.stderr)
    return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
