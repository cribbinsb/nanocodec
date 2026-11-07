"""Bounded optional RAM scratch for display-sized metric inputs.

NC_VMAF_RAM_ROOT names a tmpfs directory shared by all evaluation workers.
Four advisory leases each reserve up to4GiB, capping RAM buffers at16GiB.
Larger inputs or memory pressure retain the ordinary disk path and its existing
free-space floor.
Scratch location changes no input pixels, preprocessing flags or metric identity.
"""
from __future__ import annotations

from contextlib import contextmanager
import fcntl
import os
from pathlib import Path
import shutil
import tempfile
import time

from .diskguard import DiskBudgetExceeded, MIN_FREE_BYTES

RAM_SLOTS = 4
RAM_BUDGET_BYTES = 16 << 30
RAM_MEMORY_RESERVE_BYTES = 2 << 30
RAM_FILESYSTEM_RESERVE_BYTES = 256 << 20


def available_memory() -> int:
    """Linux reclaimable memory; unknown availability disables RAM scratch."""
    try:
        for line in Path('/proc/meminfo').read_text().splitlines():
            if line.startswith('MemAvailable:'):
                return int(line.split()[1]) * 1024
    except (OSError, ValueError):
        pass
    return 0


def _ram_eligible(root: Path, required: int) -> bool:
    return (0 <= required <= RAM_BUDGET_BYTES
            and available_memory() >= RAM_BUDGET_BYTES + RAM_MEMORY_RESERVE_BYTES
            and shutil.disk_usage(root).free >= required + RAM_FILESYSTEM_RESERVE_BYTES)


def _try_ram_leases(root: Path, slots: int) -> list:
    """Acquire a whole reservation or release every partial lease immediately."""
    leases = []
    try:
        for slot in range(RAM_SLOTS):
            handle = (root / f'.vmaf-slot-{slot}.lock').open('a+b')
            try:
                fcntl.flock(handle, fcntl.LOCK_EX | fcntl.LOCK_NB)
            except BlockingIOError:
                handle.close()
                continue
            except BaseException:
                handle.close()
                raise
            leases.append(handle)
            if len(leases) == slots:
                return leases
        return []
    finally:
        if len(leases) != slots:
            for handle in leases:
                handle.close()


@contextmanager
def metric_directory(work: Path, required: int):
    """Lease proportional RAM scratch, otherwise retain guarded disk fallback.

    Each existing lock reserves4GiB, interoperating with single-slot workers.
    Locks use separate open file descriptions, so threads and processes obey the
    same limit. Partial reservations are released before waiting; process exit
    releases locks. Never remove lock files: that would permit duplicate leases.
    """
    if required < 0:
        raise ValueError('metric scratch size must be nonnegative')
    configured = os.environ.get('NC_VMAF_RAM_ROOT')
    leases = []
    directory = work
    try:
        if configured:
            root = Path(configured)
            root.mkdir(parents=True, exist_ok=True)
            slot_bytes = RAM_BUDGET_BYTES // RAM_SLOTS
            slots = max(1, (required + slot_bytes - 1) // slot_bytes)
            while _ram_eligible(root, required):
                leases = _try_ram_leases(root, slots)
                if leases:
                    # Memory/filesystem pressure may have changed while waiting
                    # or acquiring locks. Recheck before creating display files.
                    if _ram_eligible(root, required):
                        directory = root
                    else:
                        for handle in leases:
                            handle.close()
                        leases = []
                    break
                time.sleep(0.1)
        if not leases and shutil.disk_usage(work).free - required < MIN_FREE_BYTES:
            raise DiskBudgetExceeded(f'VMAF display copies need {required} bytes while retaining the free-space floor')
        with tempfile.TemporaryDirectory(prefix='nc-vmaf-v1-', dir=directory) as tmp:
            yield Path(tmp)
    finally:
        for handle in leases:
            handle.close()
