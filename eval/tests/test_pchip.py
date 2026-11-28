"""nceval.pchip against SciPy's PchipInterpolator: bit-identical integrals and values."""
import random

import numpy as np
from scipy.interpolate import PchipInterpolator

from nceval.pchip import Pchip

CURVES = 5_000


def curves(seed: int):
    """Random short RD-like curves: 2-8 points, rising x, log rates with ties, falls and
    flat runs (every branch of the derivative rules)."""
    rng = random.Random(seed)
    for _ in range(CURVES):
        n = rng.randint(2, 8)
        x = sorted(rng.sample(range(1, 10_000), n))
        scale = rng.choice((7.0, 13.0, 100.0))
        x = [v / scale for v in x]
        y = [rng.choice((rng.uniform(1, 4), 2.5)) for _ in range(n)]
        if rng.random() < 0.5:
            y.sort()
        yield np.asarray(x), np.log10(np.asarray(y) * 100)


def test_integrals_are_bit_identical():
    rng = random.Random(1)
    for x, y in curves(0):
        ours, theirs = Pchip(x, y), PchipInterpolator(x, y)
        lo, hi = sorted(rng.uniform(x[0] - 1, x[-1] + 1) for _ in range(2))
        for a, b in ((lo, hi), (x[0], x[-1]), (hi, lo), (x[1], x[-1])):
            got, want = ours.integrate(a, b), theirs.integrate(a, b)
            assert got.tobytes() == want.tobytes() and got.shape == want.shape, (x, y, a, b)


def test_values_are_bit_identical():
    for x, y in curves(1):
        q = np.linspace(x[0] - 0.5, x[-1] + 0.5, 37)
        q = np.concatenate([q, x])
        assert Pchip(x, y)(q).tobytes() == PchipInterpolator(x, y)(q).tobytes(), (x, y)
