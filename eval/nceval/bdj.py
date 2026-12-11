"""BD-J, the benchmark's decision score (BP-3 section 9), one definition for the
benchmark's report (tools/bench/report.py) and the dev screens (nceval.jreal, nceval.interval).

BD-J of a test curve against an anchor curve on one clip is the mean, over PSNR-YUV, VMAF v1
and MS-SSIM (in dB), of the BD-rate over the quality range the two curves share. Each metric's
curve is the points that carry that metric; it first loses the points another point of it
dominates (the BP-3.9 envelope: lower or equal rate, higher or equal quality), then the points
whose quality does not rise (a fall beyond MONOTONE_TOLERANCE refuses the curve), and must keep
MIN_POINTS points.

BP-3.14 (owner, 2026-11-25): the aim is a BD for every encoder on every clip against the one
baseline. So a curve needs 2 points, and no overlap is too thin to count: only two ranges
that do not touch give no BD (DisjointRanges). The overlap fraction is returned beside each
BD, for the callers to report (THIN_OVERLAP_FRACTION) rather than exclude.

A curve is a list of (rate kbps, {metric: raw value or None}) pairs; each caller maps its own
point records onto that (the report: coded rate and pooled scores; the screens: achieved rate
and summarised scores).
"""

from __future__ import annotations

import bisect
import math
from collections.abc import Callable, Sequence

from .bdrate import BdResult, bd_rate

METRICS = ("psnr_yuv", "vmaf_v1", "ms_ssim")
#: Section 9: the points a curve needs after the envelope. Two define the interpolation (PCHIP
#: in quality space is the straight line through them), so a clip whose ladder has fewer than
#: four rungs under the 50 %-of-source cap has a BD too (owner, 2026-11-25, BP-3.14; 4 before).
MIN_POINTS = 2
#: Section 9: an overlap under this fraction of the smaller curve's quality span is counted as
#: thin in the reports. It excluded the clip up to BP-3.13; since BP-3.14 (owner, 2026-11-25)
#: it only labels, and the BD is integrated over whatever range the curves share.
THIN_OVERLAP_FRACTION = 0.5
#: A metric's raw value may fall by up to this between rising rates (a quantizer ceiling's
#: noise); within it the point is dropped, beyond it the curve is refused.
MONOTONE_TOLERANCE = {"psnr_yuv": 0.05, "vmaf_v1": 0.1, "ms_ssim": 0.0005}

Curve = Sequence[tuple[float, dict[str, float | None]]]


class NoBd(ValueError):
    """There is no BD on this clip; the message says exactly why."""


class CurveRefusal(NoBd):
    """A curve that breaks the rules (too few rising points, a quality fall)."""


#: DisjointRanges.direction: where the test curve's quality range lies against the anchor's.
TEST_ABOVE, TEST_BELOW = "above", "below"


class DisjointRanges(NoBd):
    """The two curves' quality ranges do not touch: nothing to integrate over. `direction`
    (TEST_ABOVE or TEST_BELOW) says on which side of the anchor's range the test's lies; never
    extrapolated into a BD (section 9 integrates only over the range the curves share)."""

    def __init__(self, message: str, direction: str | None = None):
        super().__init__(message)
        self.direction = direction


def ms_ssim_db(value: float) -> float:
    """MS-SSIM linearised for BD-rate interpolation (it saturates near 1)."""
    return -10.0 * math.log10(max(1e-10, 1.0 - value))


QUALITY: dict[str, Callable[[float], float]] = {"ms_ssim": ms_ssim_db}


def has_metric(curve: Curve, metric: str) -> list[int]:
    """Indices of the points that carry `metric`. A point whose pooled value is missing (None:
    the scorer gave no figure for it) is not a point of that metric's curve; it stays a point
    of the others'. The report counts them."""
    return [i for i, (_, values) in enumerate(curve) if values.get(metric) is not None]


def envelope(curve: Curve, metric: str) -> list[int]:
    """Indices of the points carrying `metric` that no other such point dominates (BP-3.9)."""
    scored = has_metric(curve, metric)
    kept = []
    for i in scored:
        rate, value = curve[i][0], curve[i][1][metric]
        dominated = any(j != i and curve[j][0] <= rate and curve[j][1][metric] >= value
                        and (curve[j][0], curve[j][1][metric]) != (rate, value)
                        for j in scored)
        if not dominated:
            kept.append(i)
    return kept


def rd_curve(curve: Curve, metric: str, use_envelope: bool = True,
             label: str = "curve") -> tuple[list[float], list[float]]:
    """Rates and qualities (QUALITY's scale) by rising rate, the rules applied.

    With the envelope no curve is refused for a fall: a point at a higher rate with a lower or
    equal quality is dominated, so what the envelope keeps rises strictly. The fall refusal
    acts only on the view without it (`use_envelope=False`, the report's --no-envelope)."""
    points = sorted((curve[i] for i in (envelope(curve, metric) if use_envelope
                                         else has_metric(curve, metric))), key=lambda p: p[0])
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
        without = len(curve) - len(has_metric(curve, metric))
        raise CurveRefusal(
            f"{label} {metric}: {len(rates)} rising point{'' if len(rates) == 1 else 's'} of "
            f"{len(curve)} coded" + (f" ({without} without the metric)" if without else ""))
    return rates, quality


def anchor_refusals(anchor: Curve, use_envelope: bool = True,
                    label: str = "anchor") -> dict[str, str]:
    """{metric: why} for each metric whose ANCHOR curve breaks the rules on a clip (empty when
    all are well formed). Section 9, V14 (BP-3.2): such a clip leaves the view for every
    family, anchor and tests alike, counted with this reason; no family's figure is withheld
    for it. One definition for the benchmark's report (report.clip_table) and the dev screens
    (devscreen.verdict, where the base arm is the anchor)."""
    refusals = {}
    for metric in METRICS:
        try:
            rd_curve(anchor, metric, use_envelope, label)
        except CurveRefusal as why:
            refusals[metric] = str(why)
    return refusals


def bd(test: Curve, anchor: Curve, metric: str, use_envelope: bool = True) -> BdResult:
    """BD-rate (%) of `test` against `anchor` on `metric` over the quality range they share,
    with that range's fraction of the smaller curve's span. Raises CurveRefusal for a curve
    that breaks the rules and DisjointRanges when the two ranges do not touch."""
    ar, aq = rd_curve(anchor, metric, use_envelope, "anchor")
    tr, tq = rd_curve(test, metric, use_envelope, "test")
    if tq[0] >= aq[-1]:
        raise DisjointRanges(f"{metric}: ranges do not touch, the test curve lies above the "
                             f"anchor's (its lowest {tq[0]:.3f} against the anchor's highest "
                             f"{aq[-1]:.3f})", TEST_ABOVE)
    if tq[-1] <= aq[0]:
        raise DisjointRanges(f"{metric}: ranges do not touch, the test curve lies below the "
                             f"anchor's (its highest {tq[-1]:.3f} against the anchor's lowest "
                             f"{aq[0]:.3f})", TEST_BELOW)
    return bd_rate(ar, aq, tr, tq, min_points=MIN_POINTS)


def bd_j(test: Curve, anchor: Curve, use_envelope: bool = True) -> float | None:
    """BD-J (%): the mean of the three metrics' BD-rates; None when any has no BD (a refused
    curve, or ranges that do not touch)."""
    try:
        values = [bd(test, anchor, metric, use_envelope).bd_rate_percent for metric in METRICS]
    except NoBd:
        return None
    return sum(values) / len(values)


def point_rate_delta(anchor: list[dict], point: dict, metric: str) -> float | None:
    """BD-rate's idea at one point: percent more rate `point` spends than the anchor's curve
    needs for the same quality (owner, 2026-11-11). Points are {"kbps": ..., metric: raw}.

    The anchor's achieved-rate curve (dominated points dropped, as in BD) is interpolated
    linearly in log rate against quality (MS-SSIM in dB), and extended along its end segments,
    to the rate R_a at which it reaches the point's quality; the delta is R_c / R_a - 1. A
    rate-control miss of the point is therefore priced, not dropped. None with fewer than two
    anchor points. Moved from nceval.jreal (removed 2026-12-09)."""
    transform = ms_ssim_db if metric == "ms_ssim" else (lambda x: x)
    rates, qualities = [], []
    for p in sorted(anchor, key=lambda p: p["kbps"]):
        quality = transform(p[metric])
        if not qualities or quality > qualities[-1]:
            rates.append(math.log(p["kbps"]))
            qualities.append(quality)
    if len(rates) < 2:
        return None
    target = transform(point[metric])
    segment = min(max(bisect.bisect_left(qualities, target) - 1, 0), len(rates) - 2)
    q0, q1 = qualities[segment], qualities[segment + 1]
    log_rate = rates[segment] + (target - q0) * (rates[segment + 1] - rates[segment]) / (q1 - q0)
    return 100.0 * (point["kbps"] / math.exp(log_rate) - 1.0)


def point_quality(anchor: list[dict], point: dict) -> float | None:
    """The single-point form of J: the mean over METRICS (equal thirds) of point_rate_delta,
    None if any is missing."""
    deltas = [point_rate_delta(anchor, point, metric) for metric in METRICS]
    return None if None in deltas else sum(deltas) / len(deltas)
