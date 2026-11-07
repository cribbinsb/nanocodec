"""Bounded optional RAM scratch for display-sized metric inputs.

NC_VMAF_RAM_ROOT names a tmpfs directory shared by all evaluation workers.
Four advisory leases cap simultaneous RAM buffers at16GiB. Larger inputs or
memory pressure retain the ordinary disk path and its existing free-space floor.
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
    return (required <= RAM_BUDGET_BYTES // RAM_SLOTS
            and available_memory() >= RAM_BUDGET_BYTES + RAM_MEMORY_RESERVE_BYTES
            and shutil.disk_usage(root).free >= required + RAM_FILESYSTEM_RESERVE_BYTES)


@contextmanager
def metric_directory(work: Path, required: int):
    """Lease RAM scratch when requested and affordable, otherwise use disk.

    Locks are held on separate open file descriptions, so threads in one worker
    process obey the same limit as separate processes. Process exit releases them.
    Lock files stay in place; removing them would permit two leases on one slot.
    """
    configured = os.environ.get('NC_VMAF_RAM_ROOT')
    lease = None
    directory = work
    if configured:
        root = Path(configured)
        root.mkdir(parents=True, exist_ok=True)
        if _ram_eligible(root, required):
            while lease is None:
                for slot in range(RAM_SLOTS):
                    handle = (root / f'.vmaf-slot-{slot}.lock').open('a+b')
                    try:
                        fcntl.flock(handle, fcntl.LOCK_EX | fcntl.LOCK_NB)
                    except BlockingIOError:
                        handle.close()
                        continue
                    lease = handle
                    break
                if lease is None:
                    time.sleep(0.1)
            # Waiting for another measurement must not bypass a newer memory
            # shortage. The ordinary disk path remains guarded independently.
            if _ram_eligible(root, required):
                directory = root
            else:
                lease.close()
                lease = None
    try:
        if lease is None and shutil.disk_usage(work).free - required < MIN_FREE_BYTES:
            raise DiskBudgetExceeded(f'VMAF display copies need {required} bytes while retaining the free-space floor')
        with tempfile.TemporaryDirectory(prefix='nc-vmaf-v1-', dir=directory) as tmp:
            yield Path(tmp)
    finally:
        if lease is not None:
            lease.close()
