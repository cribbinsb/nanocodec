"""Temporal quality measures of one encode, from its per-frame series: quality pulsing at key
frames, flicker (slow pumping) and the worst runs of frames. Per-frame series in, numbers out.

Moved unchanged from nceval.jreal (2026-12-09), whose J_real objective and aggregation were
removed with the old screens; these measures stay because they are the definitions of
"does a cadence or a key frame make the quality pulse" (owner, 2026-12-09).
nceval.rc_stability uses `periodic_pulse`.

Per point (one encode), from per-frame quality and the key-frame flags (`temporal_stats`):

  worst_psnr_y, worst_vmaf_v1   the lowest WORST_FRACTION of WORST_WINDOW-frame window
                                means, windows counted from each key as for flicker: the
                                designed coarse frames of a 2- or 4-frame layer period (L1T2,
                                L1T3) or cadence are not visible bad frames at 30 fps, a run
                                of bad frames is (149 P frames: the worst of 37 windows)
  worst_frame_psnr_y, worst_frame_vmaf_v1    the per-frame form: mean of the lowest
                                WORST_FRACTION of P frames
  flicker_psnr_y                pumping: mean |difference| of the mean PSNR-Y of consecutive
                                FLICKER_WINDOW-frame windows. The windows start after each key
                                and end at a period-8 cadence base frame, so the designed 2-8
                                frame QP sawtooth of a pseudo-layer cadence averages out and
                                only slower quality swings count
  flicker_frame_psnr_y          mean |PSNR-Y(i) - PSNR-Y(i-1)| over consecutive frame pairs
                                that contain no key frame
  first_key_pulse_psnr_y        the first key frame's PSNR-Y minus the median P-frame PSNR-Y
  periodic_key_pulse_psnr_y     mean over keys after the first of PSNR-Y(key) minus the median
                                of the PULSE_NEIGHBOURS P frames before it (the jump a viewer
                                sees); None when there is no such key
  periodic_key_psnr_y, periodic_pre_key_psnr_y    the two sides of that jump

`key_attributed_pulse` is the guard's reading of a pulse change between two encodes: it
counts only as far as the key itself got worse.
"""

from __future__ import annotations

import math
import statistics
from typing import Sequence

#: The share of frames (or windows) the worst-quality measures average.
WORST_FRACTION = 0.01
#: Frames per flicker window: the deepest flat cadence period (8), so a
#: window holds whole cadence cycles (two of period 4).
FLICKER_WINDOW = 8
#: Frames per worst-1% window: the deepest temporal-layer period (L1T3, 4),
#: which holds whole L1T2 periods and period-4 cadence cycles too. One
#: window for every encoder, so A/B and anchor comparisons stay like for like.
WORST_WINDOW = 4
#: P frames before a periodic key that define its neighbours' level.
PULSE_NEIGHBOURS = 8


def worst_mean(values: Sequence[float], fraction: float = WORST_FRACTION) -> float:
    """Mean of the lowest `fraction` of values (at least one)."""
    ordered = sorted(values)
    count = max(1, math.ceil(len(ordered) * fraction))
    return sum(ordered[:count]) / count


def temporal_stats(psnr_y: Sequence[float], vmaf_v1: Sequence[float],
                   keys: Sequence[bool]) -> dict[str, float]:
    """Worst-1%, flicker and key pulse of one point (see the module docstring)."""
    if not len(psnr_y) == len(vmaf_v1) == len(keys):
        raise ValueError("per-frame series differ in length")
    steady = [i for i, key in enumerate(keys) if not key]
    if not steady:
        raise ValueError("no non-key frames")
    key_frames = [i for i, key in enumerate(keys) if key]
    pairs = [i for i in range(1, len(keys)) if not keys[i] and not keys[i - 1]]
    steady_psnr = statistics.median(psnr_y[i] for i in steady)
    return {
        "worst_psnr_y": worst_mean(window_means(psnr_y, keys, WORST_WINDOW)
                                   or [psnr_y[i] for i in steady]),
        "worst_vmaf_v1": worst_mean(window_means(vmaf_v1, keys, WORST_WINDOW)
                                    or [vmaf_v1[i] for i in steady]),
        "worst_frame_psnr_y": worst_mean([psnr_y[i] for i in steady]),
        "worst_frame_vmaf_v1": worst_mean([vmaf_v1[i] for i in steady]),
        "flicker_psnr_y": window_flicker(psnr_y, keys),
        "flicker_frame_psnr_y": (sum(abs(psnr_y[i] - psnr_y[i - 1]) for i in pairs) / len(pairs)
                                 if pairs else 0.0),
        "first_key_pulse_psnr_y": psnr_y[key_frames[0]] - steady_psnr if key_frames else 0.0,
        "periodic_key_pulse_psnr_y": periodic_pulse(psnr_y, keys, key_frames[1:]),
        **periodic_levels(psnr_y, keys, key_frames[1:]),
    }


def periodic_levels(psnr_y: Sequence[float], keys: Sequence[bool],
                    later_keys: list[int]) -> dict[str, float]:
    """The later keys' own PSNR-Y and that of the P frames just before them (the two
    sides of the periodic pulse), means over the later keys; {} without one."""
    pairs = []
    for key in later_keys:
        before = [psnr_y[i] for i in range(max(0, key - PULSE_NEIGHBOURS), key) if not keys[i]]
        if before:
            pairs.append((psnr_y[key], statistics.median(before)))
    if not pairs:
        return {}
    return {"periodic_key_psnr_y": sum(k for k, _ in pairs) / len(pairs),
            "periodic_pre_key_psnr_y": sum(p for _, p in pairs) / len(pairs)}


def key_attributed_pulse(raw: float | None, key: float | None) -> float | None:
    """The part of a pulse change the guard counts (owner rule, 2026-11-16; computed in
    the tool since 2026-11-21): a pulse that grows because the P frames got better is
    not a block, so per clip it counts only as far as the key itself got worse,
    min(d|pulse|, max(0, -d key)). Without a key delta (results from before the key
    term), the raw change."""
    if raw is None:
        return None
    return raw if key is None else min(raw, max(0.0, -key))


def key_runs(values: Sequence[float], keys: Sequence[bool], size: int) -> list[list[float]]:
    """Per run of P frames between keys, the means of its whole `size`-frame
    windows counted from the key (key frames and a trailing partial window
    left out)."""
    starts = ([] if keys[0] else [-1]) + [i for i, key in enumerate(keys) if key]
    runs = []
    for n, start in enumerate(starts):
        end = starts[n + 1] if n + 1 < len(starts) else len(keys)
        runs.append([statistics.fmean(values[i:i + size])
                     for i in range(start + 1, end - size + 1, size)])
    return runs


def window_means(values: Sequence[float], keys: Sequence[bool], size: int) -> list[float]:
    """Every whole `size`-frame window mean of [`key_runs`]."""
    return [mean for run in key_runs(values, keys, size) for mean in run]


def window_flicker(psnr_y: Sequence[float], keys: Sequence[bool]) -> float:
    """Mean |change| of the mean PSNR-Y between consecutive whole
    FLICKER_WINDOW-frame windows, counted from each key; 0 when no two
    windows exist."""
    steps = [abs(b - a) for means in key_runs(psnr_y, keys, FLICKER_WINDOW)
             for a, b in zip(means, means[1:])]
    return sum(steps) / len(steps) if steps else 0.0


def periodic_pulse(psnr_y: Sequence[float], keys: Sequence[bool],
                   later_keys: list[int]) -> float | None:
    """Mean jump of each later key over the P frames just before it."""
    jumps = []
    for key in later_keys:
        before = [psnr_y[i] for i in range(max(0, key - PULSE_NEIGHBOURS), key) if not keys[i]]
        if before:
            jumps.append(psnr_y[key] - statistics.median(before))
    return sum(jumps) / len(jumps) if jumps else None
