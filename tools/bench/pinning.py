"""Timing-box CPU placement shared by the benchmark's box.py and the dev CPU A/B (cpu_ab_box.py).

Standard library only: both are copied to the rented box beside their callers. The encoder
runs on one timing CPU; the harness runs on a CPU of another physical core, never on the
timing CPU's SMT sibling (measured on c6a.large, where the only other vCPU is the sibling:
+7.6 % encode time, 4-12 % by encoder; benchmark procedure response 2, T15).
"""

from __future__ import annotations

import os
from pathlib import Path


def cpus(spec: str) -> list[int]:
    """A kernel CPU list ("0-2,5") as CPU numbers."""
    out = []
    for part in spec.split(","):
        first, _, last = part.partition("-")
        out += range(int(first), int(last or first) + 1)
    return out


def harness_cpu(cpu: int) -> int | None:
    """The first CPU this process may use that is not on `cpu`'s physical core, else None."""
    siblings = Path(f"/sys/devices/system/cpu/cpu{cpu}/topology/thread_siblings_list")
    shared = set(cpus(siblings.read_text().strip()))
    others = sorted(os.sched_getaffinity(0) - shared)
    return others[0] if others else None


def pin_harness(cpu: int) -> int:
    """Pin this process to `harness_cpu(cpu)`; returns it. Refuses (RuntimeError) a box whose
    every other CPU shares the timing CPU's core."""
    other = harness_cpu(cpu)
    if other is None:
        raise RuntimeError(f"every other CPU shares CPU {cpu}'s core: use a larger instance")
    os.sched_setaffinity(0, {other})
    return other
