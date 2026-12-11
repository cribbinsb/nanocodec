"""How many streams this PC's scoring passes score at once, and whether a pass runs as fast
as the PC can score: the one definition of the local scoring concurrency (tools/bench/score.py,
tools/bench/localscore.py, `fleet.py score`, the point engine's GPU slots, nceval.slots).

Owner, 2026-12-10 (the 10th+ time): passes kept running about 3x below the PC's measured rate
because the worker count was left at a small default or capped by whoever launched them, and
nobody looked at the rate achieved. So the count is sized here, from the machine's load at
start, and every pass reports its rate beside the reference and warns when it is far below it.

Standard library only: score.py imports it on the scoring boxes too (fleet.BOX_MODULES).
"""

from __future__ import annotations

import os
import time
from collections.abc import Callable
from pathlib import Path

#: The scoring workers (streams scored at once by one pass); unset: `scoring_workers`.
WORKERS_ENV = "NC_LOCAL_SCORE_WORKERS"
#: score.py processes per local pass, each over its share of the streams (measured
#: 2026-11-26: one process with 6 workers scored ~150 frames/s against ~80 with one, its frame
#: pumping and PSNR sharing one Python interpreter; several processes scale with the cores).
PROCESSES_ENV = "NC_LOCAL_SCORE_PROCESSES"
#: Workers at most: one VMAFx server with about 24 workers scored 1,344 frames/s end to end on
#: 540p bench streams; the card saturates at 4-6 concurrent runs of one server, so more
#: workers only add CPU (docs/handoff/vmafx-gpu.md, "Server count and the frame fan-out,
#: 2026-11-28"). Also the point engine's machine-wide GPU slots (nceval.slots).
SCORING_WORKERS_MAX = 24
#: Workers at least, however loaded the PC (coordinator, 2026-12-10: scoring is priority
#: work; at 4 a busy PC scored slower than before the sizing).
SCORING_WORKERS_MIN = 12
#: Seconds of /proc/stat sampled for the CPUs busy at normal priority (`busy_cpus`).
BUSY_SAMPLE_S = 1.0
#: The PC's reference scoring rate, frames/s end to end (one server, ~24 workers, 540p:
#: 1,344 measured; docs/handoff/vmafx-gpu.md, "Server count and the frame fan-out, 2026-11-28").
REFERENCE_FRAMES_PER_S = 1300
#: Seconds between a pass's rate reports.
REPORT_EVERY_S = 60
#: A report is slow below this share of the reference rate ...
SLOW_SHARE = 0.5
#: ... and this many slow reports in a row print a WARNING.
SLOW_REPORTS = 2


def cpu_ticks() -> tuple[int, int]:
    """/proc/stat's ticks busy at normal priority (user, system, irq, softirq, steal; not
    `nice`: other agents' encodes run at nice 19 and yield to scoring) and all ticks."""
    fields = [int(v) for v in Path("/proc/stat").read_text().split("\n", 1)[0].split()[1:]]
    user, _nice, system, idle, iowait, irq, softirq, steal = fields[:8]
    busy = user + system + irq + softirq + steal
    return busy, busy + _nice + idle + iowait


def busy_cpus(nproc: int, sample_s: float = BUSY_SAMPLE_S) -> float:
    """CPUs busy at normal priority over `sample_s` (`cpu_ticks`)."""
    busy0, total0 = cpu_ticks()
    time.sleep(sample_s)
    busy1, total1 = cpu_ticks()
    return nproc * (busy1 - busy0) / max(total1 - total0, 1)


def scoring_workers(env: dict[str, str] | None = None, nproc: int | None = None,
                    busy: float | None = None) -> tuple[int, str]:
    """The workers a pass starts with, and a one-line reason: WORKERS_ENV when set, else as
    many as the machine can take now: its CPUs less those busy at normal priority (niced
    work yields to scoring), within SCORING_WORKERS_MIN..SCORING_WORKERS_MAX."""
    env = os.environ if env is None else env
    if env.get(WORKERS_ENV):
        workers = int(env[WORKERS_ENV])
        if workers < 1:
            raise ValueError(f"{WORKERS_ENV} must be positive")
        return workers, f"scoring workers: {workers} (set by {WORKERS_ENV})"
    nproc = nproc if nproc is not None else len(os.sched_getaffinity(0))
    busy = busy if busy is not None else busy_cpus(nproc)
    free = max(0, int(nproc - busy))
    workers = max(SCORING_WORKERS_MIN, min(SCORING_WORKERS_MAX, free))
    return workers, (f"scoring workers: {workers} = {free} free CPUs ({nproc} less {busy:.1f} "
                     f"busy at normal priority) within {SCORING_WORKERS_MIN}.."
                     f"{SCORING_WORKERS_MAX}; {WORKERS_ENV} overrides")


def rate_line(streams: int, frames: int, seconds: float, reference: float | None) -> str:
    """The rate a pass achieved so far: streams/min and frames/s, beside `reference`."""
    seconds = max(seconds, 1e-9)
    line = (f"rate: {streams} streams, {frames} frames in {seconds:.0f} s = "
            f"{streams * 60 / seconds:.0f} streams/min, {frames / seconds:.0f} frames/s")
    if reference:
        line += (f" (reference {reference:.0f} frames/s, {frames / seconds / reference:.0%}; "
                 f"docs/handoff/vmafx-gpu.md 2026-11-28)")
    return line


class RateWatch:
    """A pass's rate reports (`report`, every REPORT_EVERY_S and at the end) and the slow
    rule: SLOW_REPORTS reports in a row whose interval rate is under SLOW_SHARE of the
    reference."""

    def __init__(self, reference: float | None) -> None:
        self.reference = reference
        self.slow_streak = 0
        self._last = (0, 0.0)  # frames and seconds at the previous report

    def report(self, streams: int, frames: int, seconds: float) -> tuple[str, bool]:
        """The rate line, and whether it is the warning's turn (the slow rule holds)."""
        interval = (frames - self._last[0]) / max(seconds - self._last[1], 1e-9)
        self._last = (frames, seconds)
        slow = bool(self.reference) and interval < SLOW_SHARE * self.reference
        self.slow_streak = self.slow_streak + 1 if slow else 0
        return rate_line(streams, frames, seconds, self.reference), \
            self.slow_streak >= SLOW_REPORTS


def warning_line(in_use: int, chosen: int, server_cpu: str, reference: float) -> str:
    """The slow pass's WARNING, naming what it sees."""
    return (f"WARNING: scoring under {SLOW_SHARE:.0%} of the reference {reference:.0f} "
            f"frames/s for {SLOW_REPORTS}+ reports: workers in use {in_use} of {chosen} "
            f"chosen, VMAFx server CPU {server_cpu}, load {os.getloadavg()[0]:.1f} on "
            f"{len(os.sched_getaffinity(0))} CPUs")


def _cpu_seconds(pid: int) -> float:
    fields = Path(f"/proc/{pid}/stat").read_text().rsplit(")", 1)[1].split()
    return (int(fields[11]) + int(fields[12])) / os.sysconf("SC_CLK_TCK")  # utime + stime


def server_cpu_probe() -> Callable[[], str]:
    """A probe of the VMAFx servers' CPU share (% of one core) since its previous call."""
    from nceval import gpuserve  # the PC only: the boxes have no server
    last: dict[int, tuple[float, float]] = {}

    def probe() -> str:
        shares = []
        for server in gpuserve.servers():
            try:
                now = (_cpu_seconds(server.pid), time.monotonic())
            except OSError:
                continue
            before = last.get(server.pid)
            last[server.pid] = now
            if before:
                shares.append((now[0] - before[0]) / max(now[1] - before[1], 1e-9))
        return " + ".join(f"{s:.0%}" for s in shares) if shares else "unknown (no sample)"
    return probe
