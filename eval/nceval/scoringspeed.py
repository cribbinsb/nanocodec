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
from dataclasses import dataclass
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
@dataclass(frozen=True)
class ScorerReference:
    """A measured scoring rate and what it holds for: the scorer build, the GPU and the
    stream mix (a mix of smaller pictures or shorter streams scores fewer pixels per second;
    one with more CPU-decoded streams costs more CPU)."""

    frames_per_s: float
    mpx_per_s: float
    scorer: str
    gpu: str
    mix: str
    source: str


#: The PC's reference scoring rate, all passes on the GPU together (the scorer's rate, not
#: one pass's: two passes at once each see about half).
REFERENCE = ScorerReference(
    frames_per_s=2900, mpx_per_s=1300,
    scorer="VMAFx serve13 (NVDEC inside the scorer), one server",
    gpu="RTX 5090 (this PC)",
    mix="bp4-fasthist history streams: 0.45 Mpx a frame, 410 frames a stream, a third of "
        "the streams (VVC, AV2) decoded on the CPU",
    source="2026-12-11: the c8g and c8i history passes together 02:24-02:51, 2,950 frames/s "
           "and 1,324 Mpx/s; one pass alone on a 378-stream sample (0.36 Mpx, 343 frames a "
           "stream) 2,700-3,000 frames/s (work/scorer-speed-plan-20261211.md)")
REFERENCE_FRAMES_PER_S = REFERENCE.frames_per_s
#: The machine-wide ledger of completed streams (`CompletionLedger`), under nceval.tempdirs.
LEDGER_NAME = "nanocodec-scoring-completions.log"
#: The ledger is cut back to its last LEDGER_KEEP_S once it passes LEDGER_MAX_BYTES
#: (about 50,000 completions).
LEDGER_MAX_BYTES = 1 << 20
LEDGER_KEEP_S = 3600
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
        line += f" (this pass; the scorer's reference is {reference:.0f} frames/s)"
    return line


class CompletionLedger:
    """Every local pass's completed streams, machine-wide: one line `UNIX_TIME FRAMES` per
    stream, appended by each score.py process. A pass judges the scorer by the frames all
    passes completed in its report interval, so two passes sharing the GPU (each at about half
    the rate) do not read as slow, and one process of a sharded pass is not held to its
    share of a divided reference (2026-12-11: the c8g and c8i passes each scored 1,474
    frames/s while the scorer ran at its full ~2,950). Streams scored outside score.py (the
    point engine's dev screens) are not in it, so a pass beside a screen can still read slow."""

    def __init__(self, path: Path) -> None:
        self.path = path

    @classmethod
    def machine(cls) -> CompletionLedger:
        """The PC's ledger (under nceval.tempdirs: the PC only, like `server_cpu_probe`)."""
        from nceval import tempdirs
        return cls(tempdirs.root() / LEDGER_NAME)

    def record(self, frames: int, now: float | None = None) -> None:
        """One completed stream of `frames` frames. Each line is one O_APPEND write, so
        processes appending at once never interleave."""
        line = f"{time.time() if now is None else now:.3f} {frames}\n".encode()
        fd = os.open(self.path, os.O_WRONLY | os.O_APPEND | os.O_CREAT, 0o600)
        try:
            os.write(fd, line)
            size = os.fstat(fd).st_size
        finally:
            os.close(fd)
        if size > LEDGER_MAX_BYTES:
            self._trim(time.time() - LEDGER_KEEP_S)

    def _trim(self, cutoff: float) -> None:
        """Keep the lines after `cutoff`. A line another process appends during the rewrite
        can be lost: it only moves one report's aggregate, never a score."""
        kept = [line for line in self._lines() if line[0] >= cutoff]
        staged = self.path.with_name(f"{self.path.name}.{os.getpid()}.new")
        staged.write_text("".join(f"{t:.3f} {n}\n" for t, n in kept))
        os.replace(staged, self.path)

    def _lines(self) -> list[tuple[float, int]]:
        try:
            text = self.path.read_text()
        except FileNotFoundError:
            return []
        lines = []
        for raw in text.splitlines():
            parts = raw.split()
            if len(parts) == 2:
                lines.append((float(parts[0]), int(parts[1])))
        return lines

    def frames_between(self, start: float, end: float) -> int:
        """Frames of the streams all passes completed in (start, end] (unix seconds)."""
        return sum(n for t, n in self._lines() if start < t <= end)


class RateWatch:
    """A pass's rate reports (`report`, every REPORT_EVERY_S and at the end) and the slow
    rule: SLOW_REPORTS reports in a row whose interval rate is under SLOW_SHARE of the
    reference. With a ledger the interval rate judged is the scorer's (all passes'
    completions in the interval); without one, the pass's own."""

    def __init__(self, reference: float | None, ledger: CompletionLedger | None = None) -> None:
        self.reference = reference
        self.ledger = ledger
        self.slow_streak = 0
        self._last = (0, 0.0, time.time())  # frames, seconds and unix time at the last report

    def report(self, streams: int, frames: int, seconds: float,
               now: float | None = None) -> tuple[str, bool]:
        """The rate line, and whether it is the warning's turn (the slow rule holds)."""
        now = time.time() if now is None else now
        last_frames, last_seconds, last_now = self._last
        span = max(seconds - last_seconds, 1e-9)
        interval = (frames - last_frames) / span
        self._last = (frames, seconds, now)
        line = rate_line(streams, frames, seconds, self.reference)
        if self.ledger is not None:
            interval = self.ledger.frames_between(last_now, now) / max(now - last_now, 1e-9)
            line += f"; all passes on the GPU in the last {span:.0f} s: {interval:.0f} frames/s"
            if self.reference:
                line += f" ({interval / self.reference:.0%} of the reference)"
        slow = bool(self.reference) and interval < SLOW_SHARE * self.reference
        self.slow_streak = self.slow_streak + 1 if slow else 0
        return line, self.slow_streak >= SLOW_REPORTS


def warning_line(in_use: int, chosen: int, server_cpu: str, reference: float) -> str:
    """The slow pass's WARNING, naming what it sees."""
    return (f"WARNING: the GPU's scoring (all passes) under {SLOW_SHARE:.0%} of the reference "
            f"{reference:.0f} frames/s for {SLOW_REPORTS}+ reports: workers in use {in_use} of {chosen} "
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
