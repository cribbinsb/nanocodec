"""The offline analysis-search model (tools/dev/me_policy.py): H.264 mvd bins, the oracle
classes, the free prediction, and a policy's cost and result on a hand-built oracle."""
import sys
from pathlib import Path

import numpy as np

REPO = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO / "tools" / "dev"))
import me_policy as mp  # noqa: E402


def oracle(zero, colocated, best, best_mv=(5, 0), colocated_mv=(4, 0)):
    """One frame of 1x2 blocks: SADs at zero, at the co-located vector, its radii, the best."""
    rows, cols, k, r = 1, 2, 8, len(mp.RADII)
    within = np.full((1, rows, cols, k, r), 10_000, np.int32)
    within[..., mp.ZERO, :] = zero
    within[..., mp.COLOCATED, :] = colocated
    within[..., mp.COLOCATED, mp.RADII.index(1):] = best
    within[..., mp.TODAY, :] = colocated
    cand = np.zeros((1, rows, cols, k, 2), np.int32)
    cand[..., mp.COLOCATED, :] = colocated_mv
    cand[..., mp.TODAY, :] = colocated_mv
    return {"within": within, "candidates": cand, "best": np.full((1, rows, cols), best),
            "best_mv": np.tile(np.asarray(best_mv, np.int32), (1, rows, cols, 1)),
            "valid": np.ones((1, rows, cols), bool)}


def test_mvd_bins_match_h264():
    assert mp.mvd_bins(np.array([0, 1, 8, 9])).tolist() == [1, 3, 10, 14]


def test_classes():
    assert (mp.classify(oracle(100, 200, 100)) == 0).all()      # zero is enough: static
    assert (mp.classify(oracle(900, 300, 290)) == 1).all()      # predictor +-1: smooth
    o = oracle(900, 800, 100)
    o["within"][..., mp.COLOCATED, :] = 800
    assert (mp.classify(o) == 2).all()                          # nothing free is near


def test_policy_refines_then_stops():
    o = oracle(900, 300, 290)
    p = mp.Policy(refine=1, recover=0, trigger=10.0, floor=1.0, wide=0, spatial=False)
    r = mp.run_policy(o, p, np.full((1, 1, 2), 20.0), mp.SQRT_LAMBDA)
    # Co-located is a free position beyond zero (1), the radius-1 window adds 8.
    assert r["cost"].tolist() == [[[9.0, 9.0]]]
    assert r["sad"].tolist() == [[[290, 290]]]
    assert not r["recovered"].any()


def test_policy_falls_back_to_today_when_unexpectedly_bad():
    o = oracle(900, 800, 100)
    p = mp.Policy(refine=0, recover=0, trigger=0.9, floor=0.1, wide=0, spatial=False)
    r = mp.run_policy(o, p, np.full((1, 1, 2), 20.0), mp.SQRT_LAMBDA)
    assert r["recovered"].all()
    assert r["cost"].tolist() == [[[21.0, 21.0]]]


def test_predicted_static_is_zero_best_free():
    assert (mp.predict_class(oracle(100, 200, 100), 1.25, 4.0) == 0).all()
    assert (mp.predict_class(oracle(900, 300, 290), 1.25, 4.0) == 1).all()
