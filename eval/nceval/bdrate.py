"""Bjøntegaard delta rate (BD-rate).

Method, following current JVET/AOM practice and the pitfalls catalogued in
Herglotz et al., "The Bjøntegaard Bible" (IEEE TIP 2024):

- Interpolate log10(bitrate) as a function of quality with a monotone
  piecewise-cubic (PCHIP) curve through every RD point. The classic cubic
  polynomial fit over 4 points overshoots badly with 6+ points or
  irregular spacing.
- Integrate both curves over the *overlapping* quality range only, and report
  how much of each curve that overlap covers. A BD-rate computed from a small
  overlap is noise, and is flagged instead of trusted.
- For saturating metrics (VMAF, MS-SSIM) callers can transform quality first
  (e.g. -log10(1 - ssim)) so the interpolation sees a near-linear curve.

Result: average % bitrate change of `test` vs `anchor` at equal quality.
Negative means the test codec needs fewer bits.
"""

from __future__ import annotations

from dataclasses import dataclass
from typing import Sequence

import numpy as np
from scipy.interpolate import PchipInterpolator

# Below this fraction of either curve's quality span the result is unreliable.
MIN_OVERLAP_FRACTION = 0.5


@dataclass(frozen=True)
class BdResult:
    bd_rate_percent: float | None
    overlap_fraction: float  # overlap / min(anchor span, test span)
    reliable: bool


# Reported BD-rates use four or more points. Staged screens use three outer
# points in their first stage; the error that adds was measured (nceval.screen).
MIN_POINTS = 4


def bd_rate(anchor_kbps: Sequence[float], anchor_quality: Sequence[float],
            test_kbps: Sequence[float], test_quality: Sequence[float],
            min_points: int = MIN_POINTS) -> BdResult:
    a_q, a_lr = _sorted_curve(anchor_kbps, anchor_quality, min_points)
    t_q, t_lr = _sorted_curve(test_kbps, test_quality, min_points)

    lo = max(a_q[0], t_q[0])
    hi = min(a_q[-1], t_q[-1])
    smaller_span = min(a_q[-1] - a_q[0], t_q[-1] - t_q[0])
    if hi <= lo or smaller_span <= 0:
        return BdResult(bd_rate_percent=None, overlap_fraction=0.0, reliable=False)
    overlap = (hi - lo) / smaller_span

    a_int = PchipInterpolator(a_q, a_lr).integrate(lo, hi)
    t_int = PchipInterpolator(t_q, t_lr).integrate(lo, hi)
    mean_log_diff = (t_int - a_int) / (hi - lo)
    percent = (10.0 ** mean_log_diff - 1.0) * 100.0
    return BdResult(bd_rate_percent=float(percent), overlap_fraction=float(overlap),
                    reliable=overlap >= MIN_OVERLAP_FRACTION)


def _sorted_curve(kbps: Sequence[float], quality: Sequence[float],
                  min_points: int = MIN_POINTS) -> tuple[np.ndarray, np.ndarray]:
    """Return (quality, log10 rate) sorted by quality, requiring a usable curve."""
    if len(kbps) != len(quality):
        raise ValueError("rate and quality lists differ in length")
    if len(kbps) < min_points:
        raise ValueError(f"BD-rate needs at least {min_points} RD points per curve")
    q = np.asarray(quality, dtype=float)
    r = np.asarray(kbps, dtype=float)
    if np.any(r <= 0):
        raise ValueError("bitrates must be positive")
    order = np.argsort(q)
    q, r = q[order], r[order]
    if np.any(np.diff(q) <= 0):
        # Equal quality at two rates means the curve is not a function of quality;
        # usually a sign the QP sweep is too dense or saturated.
        raise ValueError("quality values must be strictly increasing across RD points")
    return q, np.log10(r)
