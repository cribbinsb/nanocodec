"""Wall-time budget for evaluation runs (PROCEDURES: no run longer than 30 min).

Before a screen, sweep or remeasure starts, its points are priced with a
simple measured cost model and divided by the CPU slots this process may
hold (nceval.slots.owner_share). A run estimated over `MAX_MINUTES` is
refused with suggested cuts unless `--over-budget` is given, which is logged
to ~/nanocodec-data/run/over-budget.log.

Cost model (2026-11-08, 5950X under the usual load ~40): a gated, natively
scored 720p 150-frame point (encode with streamed recon, our decoder, sampled
standard decoders, PSNR + libvmaf) costs ~10 CPU-seconds, i.e. about
`CPU_SECONDS_PER_MEGAPIXEL_FRAME` per megapixel-frame; rescoring a kept
stream (decode + metrics, no encode) about `RESCORE_FRACTION` of that.
The estimate ignores waiting for other jobs' slots, so it is a lower bound.
"""

from __future__ import annotations

import datetime
import os
from pathlib import Path

from .slots import owner_share

MAX_MINUTES = 30.0
TARGET_MINUTES = 10.0
CPU_SECONDS_PER_MEGAPIXEL_FRAME = 0.075
RESCORE_FRACTION = 0.4


class OverBudget(SystemExit):
    """Raised (exits) when a run is estimated over MAX_MINUTES."""


def point_cpu_seconds(width: int, height: int, frames: int, rescore: bool = False) -> float:
    cost = width * height / 1e6 * frames * CPU_SECONDS_PER_MEGAPIXEL_FRAME
    return cost * RESCORE_FRACTION if rescore else cost


def estimate_minutes(cpu_seconds: float) -> float:
    return cpu_seconds / owner_share() / 60.0


def check(label: str, cpu_seconds: float, cuts: str, force: bool) -> float:
    """Print the estimate; refuse (with `cuts`) above MAX_MINUTES unless forced."""
    minutes = estimate_minutes(cpu_seconds)
    print(f"budget: {label}: ~{minutes:.1f} min wall ({cpu_seconds / 60:.0f} CPU-min over "
          f"{owner_share()} slots; lower bound, excludes queueing)", flush=True)
    if minutes <= MAX_MINUTES:
        if minutes > TARGET_MINUTES:
            print(f"budget: over the {TARGET_MINUTES:g}-min target; consider: {cuts}", flush=True)
        return minutes
    if not force:
        raise OverBudget(f"refused: {label} is estimated at {minutes:.0f} min, over the "
                         f"{MAX_MINUTES:g}-min limit. Cut it: {cuts}. "
                         f"(--over-budget forces it and is logged.)")
    log = Path(os.environ.get("NC_DATA_ROOT", Path.home() / "nanocodec-data")) / "run" / "over-budget.log"
    log.parent.mkdir(parents=True, exist_ok=True)
    with log.open("a") as out:
        out.write(f"{datetime.datetime.now().isoformat(timespec='seconds')} pid={os.getpid()} "
                  f"{label}: {minutes:.0f} min forced\n")
    print(f"budget: OVER BUDGET ({minutes:.0f} min) forced with --over-budget; logged", flush=True)
    return minutes
