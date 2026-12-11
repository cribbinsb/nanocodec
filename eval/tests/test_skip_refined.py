"""tools/dev/skip_refined.py: accepts split by whether the full path left the block
residual-free at the skip candidate."""
import sys
from pathlib import Path

import numpy as np

REPO = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO / "tools" / "dev"))
import skip_refined  # noqa: E402


def test_split():
    new = np.array([True, True, True, False])
    shipped = np.array([False, False, True, False])
    skipped = np.array([True, False, True, False])
    area = np.array([1.0, 2.0, 4.0, 8.0])
    d_error = np.array([0.0, 5.0, 0.0, 9.0])
    out = skip_refined.split(new, shipped, skipped, area, d_error)
    assert out["refined"] == {"area_new": 1.0, "error_new": 0.0,
                              "area_shipped": 4.0, "error_shipped": 0.0}
    assert out["not refined"] == {"area_new": 2.0, "error_new": 5.0,
                                  "area_shipped": 0.0, "error_shipped": 0.0}
