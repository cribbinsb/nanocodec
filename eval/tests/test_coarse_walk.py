"""tools/dev/coarse_walk.py: the coarse level, the window minimum and the tile walk on a
hand-built SAD map."""
import sys
from pathlib import Path

import numpy as np
import pytest

torch = pytest.importorskip("torch")
REPO = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO / "tools" / "dev"))
import coarse_walk as cw  # noqa: E402


def bowl(ny=9, nx=41, at=(4, 33)):
    """A map whose SAD grows with the distance from `at` (one block)."""
    y, x = np.mgrid[0:ny, 0:nx]
    return torch.as_tensor((np.abs(y - at[0]) + np.abs(x - at[1])) * 10 + 5,
                           dtype=torch.int32)[None]


def test_downscale_rounds():
    p = np.array([[0, 1], [1, 1]], np.uint8)
    assert cw.downscale(p).tolist() == [[1]]


def test_window_min_and_tile_walk_reach_the_minimum():
    m = bowl()
    cy, cx = torch.tensor([4]), torch.tensor([20])
    s, by, bx = cw.window_min(m, cy, cx, 1, 4, torch)
    assert (by.item(), bx.item()) == (4, 24)          # on the right edge
    s2, y2, x2, pos, tiles = cw.walk(m, cy, cx, 1, 4, "tile", torch)
    assert (y2.item(), x2.item()) == (4, 33) and s2.item() == 5
    # The second tile is the look past the edge that finds nothing better (clamped range).
    assert tiles.item() == 2 and pos.item() == 27 + 27 + 21


def test_step_walk_moves_one_column_at_a_time():
    m = bowl(at=(4, 26))
    s2, y2, x2, pos, tiles = cw.walk(m, torch.tensor([4]), torch.tensor([20]), 1, 4, "step",
                                     torch)
    assert x2.item() == 26 and tiles.item() == 3 and pos.item() == 27 + 3 * 3


def test_grow_adds_rows_then_side_blocks():
    m = bowl(ny=9, nx=41, at=(1, 33))
    s, y, x, pos, grows = cw.grow(m, torch.tensor([4]), torch.tensor([20]), 1, 4, torch)
    assert (y.item(), x.item()) == (1, 33) and s.item() == 5
    assert grows.item() >= 3


def test_ties_go_to_the_centre():
    m = torch.full((1, 5, 9), 7, dtype=torch.int32)
    cy, cx = torch.tensor([2]), torch.tensor([4])
    s, y, x = cw.window_min(cw.tie_broken(m, cy, cx, torch), cy, cx, 1, 4, torch)
    assert (y.item(), x.item()) == (2, 4) and s.item() // cw.TIE == 7
