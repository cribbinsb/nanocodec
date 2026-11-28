"""PCHIP (monotone piecewise-cubic Hermite) interpolation of one short curve, for BD-rate.

`nceval.bdrate` integrates a PCHIP curve through each encoder's few RD points. SciPy's
`PchipInterpolator` costs about 0.15 ms to build, most of it argument checking and array
set-up, which made it a fifth of the benchmark report's time (~145,000 curves, 2026-11-28).
`Pchip` does the same arithmetic in plain floats: the same derivatives (Fritsch-Butland's
weighted harmonic mean inside, the one-sided three-point estimate at the ends), the same
Hermite coefficients, and the antiderivative and value evaluated term by term in SciPy's
order (scipy.interpolate._cubic and _ppoly.pyx, SciPy 1.13). Each operation is one IEEE
double operation in the same order, so the results are bit-identical to SciPy's, which
eval/tests/test_pchip.py checks on random curves; the benchmark report's ~145,000 BDs were
also compared, all equal, when it was adopted.
"""

from __future__ import annotations

import bisect
from collections.abc import Sequence

import numpy as np


def _sign(v: float) -> float:
    """numpy.sign for a finite float."""
    return 1.0 if v > 0 else -1.0 if v < 0 else 0.0


def _end_slope(h0: float, h1: float, m0: float, m1: float) -> float:
    """The one-sided three-point derivative at an end, kept shape-preserving
    (PchipInterpolator._edge_case)."""
    d = ((2 * h0 + h1) * m0 - h0 * m1) / (h0 + h1)
    if _sign(d) != _sign(m0):
        return 0.0
    if _sign(m0) != _sign(m1) and abs(d) > 3.0 * abs(m0):
        return 3.0 * m0
    return d


def _derivatives(h: list[float], m: list[float]) -> list[float]:
    """The derivative at each point from the interval widths `h` and slopes `m`
    (PchipInterpolator._find_derivatives)."""
    if len(m) == 1:  # two points: the straight line
        return [m[0], m[0]]
    inner = []
    for k in range(1, len(m)):
        if _sign(m[k]) != _sign(m[k - 1]) or m[k] == 0 or m[k - 1] == 0:
            inner.append(0.0)
            continue
        w1, w2 = 2 * h[k] + h[k - 1], h[k] + 2 * h[k - 1]
        inner.append(1.0 / ((w1 / m[k - 1] + w2 / m[k]) / (w1 + w2)))
    return [_end_slope(h[0], h[1], m[0], m[1]), *inner,
            _end_slope(h[-1], h[-2], m[-1], m[-2])]


class Pchip:
    """The PCHIP curve through (x, y), x strictly increasing, with at least two points;
    extrapolated from the end intervals like SciPy's default."""

    def __init__(self, x: Sequence[float], y: Sequence[float]) -> None:
        self.x = [float(v) for v in x]
        y = [float(v) for v in y]
        h = [b - a for a, b in zip(self.x, self.x[1:])]
        m = [(b - a) / w for a, b, w in zip(y, y[1:], h)]
        d = _derivatives(h, m)
        # CubicHermiteSpline's coefficients, highest power first, per interval
        self.c = []
        for i, w in enumerate(h):
            slope = (y[i + 1] - y[i]) / w
            t = (d[i] + d[i + 1] - 2 * slope) / w
            self.c.append((t / w, (slope - d[i]) / w - t, d[i], y[i]))

    def _interval(self, v: float) -> int:
        """The interval holding v: x[i] <= v < x[i + 1], the last one closed on the right,
        and the end intervals beyond the ends (_ppoly.find_interval)."""
        return min(max(bisect.bisect_right(self.x, v) - 1, 0), len(self.c) - 1)

    def _antiderivative(self, i: int, s: float) -> float:
        """The integral of interval i's cubic from its start to s past it
        (_ppoly.evaluate_poly1 with dx = -1)."""
        c0, c1, c2, c3 = self.c[i]
        z = s
        res = 0.0 + c3 * z * 1.0
        z = z * s
        res = res + c2 * z * (1.0 / 2)
        z = z * s
        res = res + c1 * z * (1.0 / 3)
        z = z * s
        return res + c0 * z * (1.0 / 4)

    def integrate(self, a: float, b: float) -> np.ndarray:
        """The integral from a to b, as SciPy's 0-d array (PPoly.integrate), so the caller's
        arithmetic on it is unchanged."""
        sign = 1.0
        if b < a:
            a, b, sign = b, a, -1.0
        first, last = self._interval(a), self._interval(b)
        total = 0.0
        for i in range(first, last + 1):
            end = self._antiderivative(i, (b if i == last else self.x[i + 1]) - self.x[i])
            start = self._antiderivative(i, a - self.x[i]) if i == first else 0.0
            total = total + (end - start)
        out = np.array(total)
        out *= sign
        return out

    def __call__(self, values: Sequence[float]) -> np.ndarray:
        """The curve at each value (_ppoly.evaluate_poly1 with dx = 0)."""
        out = []
        for v in map(float, values):
            i = self._interval(v)
            c0, c1, c2, c3 = self.c[i]
            s = v - self.x[i]
            z = 1.0
            res = 0.0 + c3 * z * 1.0
            z = z * s
            res = res + c2 * z * 1.0
            z = z * s
            res = res + c1 * z * 1.0
            z = z * s
            out.append(res + c0 * z * 1.0)
        return np.array(out)

