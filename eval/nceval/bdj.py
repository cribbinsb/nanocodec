"""BD-J, the benchmark's decision score (BP-3 section 4 and 8), one definition for the
benchmark's report (tools/bench/report.py) and the dev screens (nceval.jreal, nceval.interval).

BD-J of a test curve against an anchor curve on one clip is the mean, over PSNR-YUV, VMAF v1
and MS-SSIM (in dB), of the full-overlap BD-rate. Each metric's curve first loses the points
another point of it dominates (the BP-3.9 envelope: lower or equal rate, higher or equal
quality), then the points whose quality does not rise (a fall beyond MONOTONE_TOLERANCE refuses
the curve), and must keep MIN_POINTS points; a BD whose overlap is under
bdrate.MIN_OVERLAP_FRACTION of the span is None.

A curve is a list of (rate kbps, {metric: raw value}) pairs; each caller maps its own point
records onto that (the report: coded rate and pooled scores; the screens: achieved rate and
summarised scores).
"""

from __future__ import annotations

import math
from collections.abc import Callable, Sequence

from .bdrate import bd_rate

METRICS = ("psnr_yuv", "vmaf_v1", "ms_ssim")
#: Section 4: curve rules.
MIN_POINTS = 4
#: A metric's raw value may fall by up to this between rising rates (a quantizer ceiling's
#: noise); within it the point is dropped, beyond it the curve is refused.
MONOTONE_TOLERANCE = {"psnr_yuv": 0.05, "vmaf_v1": 0.1, "ms_ssim": 0.0005}

Curve = Sequence[tuple[float, dict[str, float]]]


class CurveRefusal(ValueError):
    """A curve that breaks the rules (too few rising points, a quality fall)."""


def ms_ssim_db(value: float) -> float:
    """MS-SSIM linearised for BD-rate interpolation (it saturates near 1)."""
    return -10.0 * math.log10(max(1e-10, 1.0 - value))


QUALITY: dict[str, Callable[[float], float]] = {"ms_ssim": ms_ssim_db}


def envelope(curve: Curve, metric: str) -> list[int]:
    """Indices of the points no other point dominates on `metric` (BP-3.9)."""
    kept = []
    for i, (rate, values) in enumerate(curve):
        value = values[metric]
        dominated = any(j != i and other_rate <= rate and other[metric] >= value
                        and (other_rate, other[metric]) != (rate, value)
                        for j, (other_rate, other) in enumerate(curve))
        if not dominated:
            kept.append(i)
    return kept


def rd_curve(curve: Curve, metric: str, use_envelope: bool = True,
             label: str = "curve") -> tuple[list[float], list[float]]:
    """Rates and qualities (QUALITY's scale) by rising rate, the rules applied."""
    points = sorted((curve[i] for i in (envelope(curve, metric) if use_envelope
                                         else range(len(curve)))), key=lambda p: p[0])
    rates, quality, raw = [], [], []
    for rate, values in points:
        value = values[metric]
        if raw and value <= raw[-1]:
            if raw[-1] - value > MONOTONE_TOLERANCE[metric]:
                raise CurveRefusal(f"{label} {metric} falls {raw[-1] - value:.4f} as its rate "
                                   f"rises")
            continue
        rates.append(rate)
        quality.append(QUALITY.get(metric, lambda x: x)(value))
        raw.append(value)
    if len(rates) < MIN_POINTS:
        raise CurveRefusal(f"{label} {metric}: {len(rates)} rising points")
    return rates, quality


def bd(test: Curve, anchor: Curve, metric: str, use_envelope: bool = True) -> float | None:
    """BD-rate (%) of `test` against `anchor` on `metric`; None when the overlap is too
    small. Raises CurveRefusal for a curve that breaks the rules."""
    ar, aq = rd_curve(anchor, metric, use_envelope, "anchor")
    tr, tq = rd_curve(test, metric, use_envelope, "test")
    result = bd_rate(ar, aq, tr, tq, min_points=MIN_POINTS)
    return result.bd_rate_percent if result.reliable else None


def bd_j(test: Curve, anchor: Curve, use_envelope: bool = True) -> float | None:
    """BD-J (%): the mean of the three metrics' BD-rates; None when any is unusable (a
    refused curve or too small an overlap)."""
    try:
        values = [bd(test, anchor, metric, use_envelope) for metric in METRICS]
    except CurveRefusal:
        return None
    return None if None in values else sum(values) / len(values)
