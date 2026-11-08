"""Machine-wide CPU slots shared by every agent's evaluation runs.

Each agent used to run its own worker pool and sleep while `uptime` showed
a load above 24. Seven uncoordinated pools oversubscribed the machine at
some moments and left it idle at others. Instead, every CPU-heavy
subprocess group of the harness (an encode with its streamed metrics, a
point's decoders, an anchor encode) holds CPU slots while it runs:

  - The pool is NC_CPU_SLOTS slots (default `DEFAULT_SLOTS`) in
    NC_SLOT_DIR (default ~/nanocodec-data/run/slots), one lock file per slot.
  - A slot is an exclusive flock(2) on its file. The kernel releases it when
    the holder exits, even after a crash or kill -9, so slots never leak and
    there is no daemon. Each acquisition opens its own file descriptions, so
    threads and processes are limited by the same pool.
  - A request for k slots takes all k or none (a partial set is released
    before retrying), so two multi-slot requests cannot deadlock.
  - Memory: a request also waits while MemAvailable is below
    `MIN_AVAILABLE_BYTES`. A streamed point needs ~100-200 MB, so this only
    trips under real memory pressure.

Workers therefore never sleep on the load average: an agent can submit as
many points as it likes (up to its 8-worker cap) and they run exactly when
slots are free. Do not nest acquisitions in one thread (holding slots while
waiting for more can starve). Timing runs still need a quiet machine.
"""

from __future__ import annotations

import fcntl
import os
import random
import time
from contextlib import contextmanager
from pathlib import Path
from typing import Iterator

DEFAULT_SLOTS = 16  # of 32 hardware threads: Mark's desktop and builds stay responsive
# Every harness subprocess runs at the lowest CPU priority, whatever the
# caller's niceness, so interactive work always wins (`low_priority`).
NICENESS = 19
MIN_AVAILABLE_BYTES = 4 << 30
POLL_SECONDS = (0.02, 0.2)  # randomised back-off between attempts


def low_priority(cmd: list[str]) -> list[str]:
    """`cmd` run at NICENESS via nice(1) (adds to the caller's niceness, capped at 19)."""
    return ["nice", "-n", str(NICENESS), *cmd]


def slot_count() -> int:
    count = int(os.environ.get("NC_CPU_SLOTS", DEFAULT_SLOTS))
    if count < 1:
        raise ValueError("NC_CPU_SLOTS must be positive")
    return count


def slot_directory() -> Path:
    default = Path(os.environ.get("NC_DATA_ROOT", Path.home() / "nanocodec-data")) / "run" / "slots"
    return Path(os.environ.get("NC_SLOT_DIR", default))


def available_memory() -> int | None:
    """Linux MemAvailable in bytes, or None if unknown (then not enforced)."""
    try:
        for line in Path("/proc/meminfo").read_text().splitlines():
            if line.startswith("MemAvailable:"):
                return int(line.split()[1]) * 1024
    except (OSError, ValueError):
        pass
    return None


def _try_acquire(directory: Path, wanted: int, total: int) -> list:
    """Lock `wanted` free slots, or none. Returns the open lock files."""
    held = []
    start = random.randrange(total)  # spread contenders over the files
    for offset in range(total):
        handle = (directory / f"slot-{(start + offset) % total:03d}.lock").open("a+b")
        try:
            fcntl.flock(handle, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            handle.close()
            continue
        except BaseException:
            handle.close()
            for other in held:
                other.close()
            raise
        held.append(handle)
        if len(held) == wanted:
            return held
    for handle in held:
        handle.close()
    return []


@contextmanager
def cpu_slots(count: int = 1) -> Iterator[None]:
    """Hold `count` machine-wide CPU slots (capped at the pool size) while inside."""
    if count < 1:
        raise ValueError("slot count must be positive")
    total = slot_count()
    wanted = min(count, total)
    directory = slot_directory()
    directory.mkdir(parents=True, exist_ok=True)
    held: list = []
    try:
        while True:
            memory = available_memory()
            if memory is None or memory >= MIN_AVAILABLE_BYTES:
                held = _try_acquire(directory, wanted, total)
                if held:
                    break
            time.sleep(random.uniform(*POLL_SECONDS))
        yield
    finally:
        for handle in held:
            handle.close()  # never delete lock files: that would allow duplicate holders


def slots_in_use() -> int:
    """How many slots are held right now, by anyone (for status displays)."""
    directory, busy = slot_directory(), 0
    for index in range(slot_count()):
        path = directory / f"slot-{index:03d}.lock"
        if not path.exists():
            continue
        with path.open("a+b") as handle:
            try:
                fcntl.flock(handle, fcntl.LOCK_EX | fcntl.LOCK_NB)
            except BlockingIOError:
                busy += 1
    return busy
