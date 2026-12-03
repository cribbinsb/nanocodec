"""tools/dev/me_calibrate.py: block SADs at recorded vectors and the median predictor."""
import sys
from pathlib import Path

import numpy as np

REPO = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO / "tools" / "dev"))
import me_calibrate as mc  # noqa: E402


def test_block_sads_follow_the_vector():
    rng = np.random.default_rng(3)
    ref = rng.integers(0, 255, (64, 64)).astype(np.uint8)
    src = np.roll(ref, (-2, -3), axis=(0, 1))          # src[y, x] = ref[y + 2, x + 3]
    mv = np.zeros((4, 4, 2), np.int64)
    mv[..., 0], mv[..., 1] = 3, 2
    sad = mc.block_sads(src, ref, mv)
    assert (sad[:3, :3] == 0).all() and sad[3, 3] > 0


def test_median_predictor():
    mv = np.zeros((2, 3, 2), np.int64)
    mv[0, 0] = (4, 0)
    mv[0, 1] = (2, 0)
    mv[0, 2] = (6, 0)
    assert mc.median_predictor(mv)[1, 1].tolist() == [2, 0]   # left 0, top 2, top-right 6


def test_fit_reports_slope_and_sign_agreement():
    x = np.array([1.0, 2.0, 3.0, -1.0])
    y = 2 * x + 1
    f = mc.fit(x, y)
    assert abs(f["slope"] - 2) < 1e-9 and abs(f["intercept"] - 1) < 1e-9
    assert f["sign_agree"] == 1.0 and abs(f["r"] - 1) < 1e-9
