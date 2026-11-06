"""Sanity tests for BD-rate: known shifts must come back exactly."""

import math
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from nceval.bdrate import bd_rate  # noqa: E402

RATES = [150.0, 220.0, 320.0, 470.0, 680.0, 1000.0]
# A plausible concave PSNR curve.
QUALITY = [30.0 + 4.0 * math.log2(r / 150.0) for r in RATES]


def test_identical_curves_give_zero():
    result = bd_rate(RATES, QUALITY, RATES, QUALITY)
    assert result.reliable
    assert abs(result.bd_rate_percent) < 1e-9


def test_uniform_rate_scaling_is_recovered():
    # Test codec reaches the same quality with 70% of the bits: -30%.
    test_rates = [r * 0.7 for r in RATES]
    result = bd_rate(RATES, QUALITY, test_rates, QUALITY)
    assert abs(result.bd_rate_percent - (-30.0)) < 1e-6


def test_disjoint_curves_are_flagged():
    shifted = [q + 100.0 for q in QUALITY]
    result = bd_rate(RATES, QUALITY, RATES, shifted)
    assert result.bd_rate_percent is None
    assert not result.reliable


if __name__ == "__main__":
    for name, fn in list(globals().items()):
        if name.startswith("test_"):
            fn()
            print(f"ok  {name}")
