"""The GPU scoring service's guards: where this PC's GPU scoring passes (tools/bench/localscore.py,
fleet.py score, the dev screens) wait their turn and what they need to start.

Guards (owner, 2026-11-24: the card is shared, and the PC crashed at 02:19 that night on GPU
memory exhaustion). A pass that cannot meet them is refused, saying what is wrong and how to
fix it, and never oversubscribes. Nothing falls back to scoring on a cloud CPU (owner,
2026-11-27: quality is scored on the local GPU only; no silent fallbacks):
  - one scoring service (`GpuQueue`, SERVICE_SLICE): at most SERVICE_COMMANDS commands
    scoring at once, one VMAFx server, one CPU quota and memory cap for them all;
  - at least START_FREE_MIB of free GPU memory (nvidia-smi) to start, waiting up to
    VRAM_WAIT_SECONDS for it;
  - no fixed quiet hours (coordinator, 2026-11-24): the free-memory gates cover anything
    else on the card.
The encode rounds on rented boxes that this module also ran for tools/dev/aws_measure.py were
removed with it (2026-12-09).
"""

from __future__ import annotations

import fcntl
import os
import subprocess
import time
from collections.abc import Callable
from pathlib import Path

from .scoringspeed import SCORING_WORKERS_MAX


#: The scoring service (owner/coordinator, 2026-11-24: one run at a time sent most
#: quicks to paid CPU scoring while the card had room): commands run side by side in
#: SERVICE_SLICE (one CPU quota and memory cap for them all), on one VMAFx server, through
#: the machine-wide GPU slots; each gets an equal share of the workers. A command holds
#: one of SERVICE_COMMANDS places only while it scores; it waits for one up to
#: QUEUE_WAIT_MINUTES.
SERVICE_SLICE = "nanocodec-gpu-score.slice"
# 4 since 2026-11-28: places are held only while scoring. Until then a command held its
# place from its start, through its arm builds' lookup and every cloud encode round, so
# places were raised 3 -> 6 -> 8 -> 16 (2026-11-27/28) while the card ran at 6-55 %: every
# place held by commands waiting on one aarch64 build or on their boxes. Four scoring commands
# at 2 workers each keep the LOCAL_SLOTS GPU slots full (the card saturates at ~4 VMAFx
# processes, nceval.slots) with each command's scoring pass finishing sooner than at 8 x 1.
SERVICE_COMMANDS = 4
#: A place is waited for mid-run: long enough for the other commands' scoring passes.
QUEUE_WAIT_MINUTES = 60
#: The places' lock files (`<prefix><n>.lock` under queue_dir). "scoring-place-" since
#: 2026-11-28, apart from the earlier whole-run "place-" files: commands of the earlier
#: code still hold those through their rounds, and must not block the new ones.
PLACE_PREFIX = "scoring-place-"
#: The waiters' tickets (`GpuQueue.acquire`), under queue_dir: places go to the oldest
#: waiters first. Until 2026-11-28 a place went to whichever poll came first, so a
#: command scoring its next batch took it back at once and older waiters starved (a
#: quick waited 5 min while three later arrivals were let in).
TICKET_DIR = "scoring-tickets"
#: A waiting command prints who holds the places this often.
PLACE_PROGRESS_SECONDS = 60
#: 2 since 2026-11-28 (15 before): with tickets each place goes to the next waiter on its
#: next poll, a few file operations.
QUEUE_POLL_SECONDS = 2
START_FREE_MIB = 8 * 1024
BATCH_FREE_MIB = 4 * 1024
VRAM_WAIT_SECONDS = 180
VRAM_POLL_SECONDS = 15
#: The scoring service's bounds (SERVICE_SLICE) and its GPU slots.
#: 800 % and 6G since 2026-11-24 (coordinator: the PC has 30 threads and 48 GB free; at
#: 400 % three concurrent final-checks would take ~50 min each, one alone took 16.7).
#: 1600 % since 2026-11-28: at 800 % the slice was throttled in 97-100 % of its periods
#: while the PC stood 62 % idle and the card at 55-64 %; a quick's 24 L1 candidate points
#: took 2.7 min to score there against 0.4 min uncontended. The decoders, source decodes
#: and frame plumbing of scoring are CPU; 16 of the PC's 26 CPUs still leave 10 for agents.
#: 2400 % since 2026-12-10 (coordinator): one core per scoring worker at the shared maximum
#: (nceval.scoringspeed.SCORING_WORKERS_MAX), our decoder being single-threaded; it had been
#: raised to 2400 % at runtime by hand, and the passes then were not throttled (0 of 98 periods).
SCOPE_CPU_QUOTA = os.environ.get("NC_GPU_SCORE_CPU_QUOTA",
                                 f"{SCORING_WORKERS_MAX * 100}%")
#: 10G since 2026-11-24 (coordinator: a 26-screen batch and other commands took the
#: slice to 6.33 of its 6.44 GB). 20G since 2026-11-28: with each command filling every GPU
#: slot (worker_share) the slice held 8.5 of 10 GB and new commands waited, silently, for
#: its headroom, while the PC had 53 GB available.
SCOPE_MEMORY_MAX = os.environ.get("NC_GPU_SCORE_MEMORY_MAX", "20G")
#: Memory a command may need in the slice (measured peaks 2026-11-24: a quick 1.25 GB, a
#: final-check 3.0 GB, page cache included), and how many of a batch's commands run at
#: once: a command or batch is admitted only while the slice has that much headroom for
#: it (`memory_reason`), never to be OOM-killed inside the slice.
COMMAND_MEMORY_BYTES = 3 << 30
#: VMAFx servers the service scores on (NC_GPU_SCORE_SERVERS overrides): one, since the
#: card time-slices the servers' contexts (gpuserve.POOL_SIZE has the measurements).
VMAFX_SERVERS = int(os.environ.get("NC_GPU_SCORE_SERVERS", "1"))


def data_root() -> Path:
    return Path(os.environ.get("NC_DATA_ROOT", Path.home() / "nanocodec-data"))


def queue_dir() -> Path:
    return data_root() / "run" / "gpu-score"


def gpu_free_mib() -> int | None:
    """Free memory of the first GPU (nvidia-smi), None when it cannot be read."""
    try:
        out = subprocess.run(["nvidia-smi", "--query-gpu=memory.free",
                              "--format=csv,noheader,nounits"], capture_output=True,
                             text=True, timeout=30)
    except (OSError, subprocess.TimeoutExpired):
        return None
    lines = out.stdout.split()
    return int(lines[0]) if out.returncode == 0 and lines and lines[0].isdigit() else None


def gate_reason(minimum_mib: int, free_mib: Callable[[], int | None] = gpu_free_mib) -> str | None:
    """Why the GPU may not score now (under `minimum_mib` free), or None."""
    free = free_mib()
    if free is None:
        return "GPU memory: nvidia-smi reports none"
    if free < minimum_mib:
        return f"GPU memory: {free} MiB free, under {minimum_mib}"
    return None


def wait_for_gpu(minimum_mib: int = BATCH_FREE_MIB,
                 free_mib: Callable[[], int | None] = gpu_free_mib,
                 wait_s: float = VRAM_WAIT_SECONDS, poll_s: float = VRAM_POLL_SECONDS,
                 sleep: Callable[[float], None] = time.sleep) -> str | None:
    """`gate_reason`, waiting up to `wait_s` for memory to free."""
    deadline = time.monotonic() + wait_s
    while True:
        reason = gate_reason(minimum_mib, free_mib)
        if reason is None or time.monotonic() >= deadline:
            return reason
        sleep(poll_s)


class GpuQueue:
    """A place in the scoring service (SERVICE_COMMANDS flocks under queue_dir): waits
    for one up to `wait_s`, in the order the waiters came (TICKET_DIR)."""

    def __init__(self, directory: Path | None = None, places: int = SERVICE_COMMANDS):
        self.directory, self.places = directory or queue_dir(), places
        self._file = None

    def acquire(self, wait_s: float = QUEUE_WAIT_MINUTES * 60,
                sleep: Callable[[float], None] = time.sleep,
                progress: Callable[[str], None] | None = None) -> str | None:
        """None once a place is held, else why not (who holds them all). `progress(line)`
        hears who holds them every PLACE_PROGRESS_SECONDS while it waits."""
        tickets = self.directory / TICKET_DIR
        tickets.mkdir(parents=True, exist_ok=True)
        ticket = tickets / f"{time.time_ns():020d}-{os.getpid()}-{id(self)}"
        ticket.touch()
        try:
            return self._wait(ticket, wait_s, sleep, progress)
        finally:
            ticket.unlink(missing_ok=True)

    def _wait(self, ticket: Path, wait_s: float, sleep: Callable[[float], None],
              progress: Callable[[str], None] | None) -> str | None:
        start = time.monotonic()
        deadline, told = start + wait_s, start
        while True:
            holders = []
            # the k-th free place is the k-th waiter's: older waiters take theirs first
            rank, free = self._rank(ticket), 0
            for place in range(self.places):
                handle = (self.directory / f"{PLACE_PREFIX}{place}.lock").open("a+")
                try:
                    fcntl.flock(handle, fcntl.LOCK_EX | fcntl.LOCK_NB)
                except BlockingIOError:
                    handle.seek(0)
                    holders.append(handle.read().strip() or "a run")
                    handle.close()
                    continue
                if free < rank:  # an older waiter's
                    free += 1
                    fcntl.flock(handle, fcntl.LOCK_UN)
                    handle.close()
                    continue
                handle.seek(0)
                handle.truncate()
                handle.write(f"pid {os.getpid()} since {time.strftime('%H:%M:%S')}\n")
                handle.flush()
                self._file = handle
                return None
            now = time.monotonic()
            if now >= deadline:
                return (f"all {self.places} places busy for {wait_s / 60:g} min, "
                        f"{rank} waiting ahead (" + "; ".join(holders) + ")")
            if progress is not None and now - told >= PLACE_PROGRESS_SECONDS:
                told = now
                progress(f"waiting {(now - start) / 60:.0f} of {wait_s / 60:g} min for a "
                         f"scoring place, {rank} waiting ahead: " + "; ".join(holders))
            sleep(QUEUE_POLL_SECONDS)

    @staticmethod
    def _rank(ticket: Path) -> int:
        """How many live waiters came before `ticket` (a dead waiter's ticket is removed)."""
        ahead = 0
        for other in sorted(ticket.parent.iterdir()):
            if other.name >= ticket.name:
                break
            if Path(f"/proc/{other.name.split('-')[1]}").exists():
                ahead += 1
            else:
                other.unlink(missing_ok=True)
        return ahead

    def release(self) -> None:
        if self._file is not None:
            fcntl.flock(self._file, fcntl.LOCK_UN)
            self._file.close()
            self._file = None


def ensure_slice(memory_bytes: int = 0) -> None:
    """SERVICE_SLICE with the service's CPU quota and memory cap, at least `memory_bytes`
    (idempotent; never lowered): every GPU-scored command's scope is placed in it."""
    quota = SCOPE_CPU_QUOTA
    shown = subprocess.run(["systemctl", "--user", "show", SERVICE_SLICE, "-p",
                            "CPUQuotaPerSecUSec", "--value"], capture_output=True, text=True).stdout
    if shown.strip().endswith("s") and shown.strip()[:-1].replace(".", "").isdigit():
        # never lower a quota raised for a benchmark's scoring (NC_GPU_SCORE_CPU_QUOTA, 1600 %
        # on 2026-11-26) from a command that runs at the default
        current = float(shown.strip()[:-1]) * 100
        quota = f"{max(current, float(quota.rstrip('%'))):.0f}%"
    memory = SCOPE_MEMORY_MAX
    shown_mem = subprocess.run(["systemctl", "--user", "show", SERVICE_SLICE, "-p", "MemoryMax",
                                "--value"], capture_output=True, text=True).stdout.strip()
    if shown_mem.isdigit() and memory.endswith("G") and int(shown_mem) > int(memory[:-1]) << 30:
        memory = shown_mem  # never lowered while a benchmark scores at a higher cap either
    if memory_bytes > (int(memory) if memory.isdigit() else int(memory[:-1]) << 30):
        memory = str(memory_bytes)  # the local passes' scopes (localscore.pass_memory_max)
    subprocess.run(["systemctl", "--user", "set-property", "--runtime", SERVICE_SLICE,
                    f"CPUQuota={quota}", f"MemoryMax={memory}"],
                   check=True, capture_output=True)


