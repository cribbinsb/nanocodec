"""tools/dev/me_closed_loop.py on a synthetic translation (CPU torch): the SAD surface, the
wave order, and policies that must find the motion from their own neighbours."""
import sys
from pathlib import Path

import numpy as np
import pytest

torch = pytest.importorskip("torch")
REPO = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO / "tools" / "dev"))
import me_closed_loop as cl  # noqa: E402
import me_policy as mp  # noqa: E402


@pytest.fixture(autouse=True)
def small_window(monkeypatch):
    monkeypatch.setattr(cl, "WINDOW_X", 12)
    monkeypatch.setattr(cl, "WINDOW_Y", 6)


def shifted(dx=5, dy=2, h=64, w=96):
    # A smooth picture (a walk needs a basin; on white noise it has none).
    yy, xx = np.mgrid[0:h + 32, 0:w + 32]
    ref = (128 + 60 * np.sin(xx / 9.0) * np.cos(yy / 7.0) + 0.02 * (xx - 40) ** 2
           ).clip(0, 255).astype(np.int16)
    src = ref[16 + dy:16 + dy + h, 16 + dx:16 + dx + w]
    return torch.as_tensor(src.copy()), torch.as_tensor(ref[16:16 + h, 16:16 + w].copy())


def test_waves_respect_dependencies():
    order = {int(b): k for k, wave in enumerate(cl.waves(3, 5)) for b in wave}
    for b, k in order.items():
        y, x = divmod(b, 5)
        for nx, ny in ((x - 1, y), (x, y - 1), (x + 1, y - 1)):
            if 0 <= nx < 5 and ny >= 0:
                assert order[ny * 5 + nx] < k


def test_surface_minimum_is_the_shift():
    src, ref = shifted()
    s16 = cl.merge4(cl.surface(src, ref, torch), torch)
    frame = cl.Frame(s16, torch)
    at = frame.flat[5].argmin().item()
    assert (at % (2 * 12 + 1) - 12, at // (2 * 12 + 1) - 6) == (5, 2)


def interior(frame):
    """Blocks whose shifted match lies inside the reference (not the right or bottom edge)."""
    y, x = np.mgrid[0:frame.rows, 0:frame.cols]
    return torch.as_tensor(((x < frame.cols - 1) & (y < frame.rows - 1)).ravel())


def test_walk_policy_finds_motion_without_predictors():
    src, ref = shifted()
    frame = cl.Frame(cl.merge4(cl.surface(src, ref, torch), torch), torch)
    n = frame.rows * frame.cols
    cands = torch.zeros((1, n, 8, 2), dtype=torch.long)
    today = torch.zeros((n, 2), dtype=torch.long)
    p = cl.Policy("t", 0, 1.0, 0.01, "walk", 8, False)
    r = {k: v[0] for k, v in cl.replay(frame, [p], cands, 1, today, torch.zeros(n),
                                       cl.Pricing(0.0, "cpu", torch), torch).items()}
    # The first block walks to the shift; the rest inherit it from their neighbours.
    inside = interior(frame)
    assert (r["mv"][inside] == torch.tensor([5, 2])).all()
    assert r["cost"][1] < r["cost"][0]


def test_fallback_takes_today_when_better():
    src, ref = shifted()
    frame = cl.Frame(cl.merge4(cl.surface(src, ref, torch), torch), torch)
    n = frame.rows * frame.cols
    cands = torch.zeros((1, n, 8, 2), dtype=torch.long)
    today = torch.tensor([[5, 2]]).repeat(n, 1)
    p = cl.Policy("t", 0, 1.0, 0.01, "none", 0, True)
    r = {k: v[0] for k, v in cl.replay(frame, [p], cands, 1, today, torch.full((n,), 20.0),
                                       cl.Pricing(0.0, "cpu", torch), torch).items()}
    inside = interior(frame)
    assert r["fell"][0] and (r["mv"][inside] == torch.tensor([5, 2])).all()
    assert r["sad"][inside].max() == 0


def test_grid_places_macroblocks():
    rec = {"leaf_frame": np.array([3, 3, 4]), "leaf_x": np.array([0, 16, 0]),
           "leaf_y": np.array([0, 16, 0]), "leaf_v": np.array([7, 9, 1])}
    g = cl.grid(rec, 3, 2, 2, "leaf_v")
    assert g.tolist() == [[7, 0], [0, 9]]


def test_batched_policies_match_single_runs():
    src, ref = shifted()
    frame = cl.Frame(cl.merge4(cl.surface(src, ref, torch), torch), torch)
    n = frame.rows * frame.cols
    today = torch.tensor([[5, 2]]).repeat(n, 1)
    price = cl.Pricing(14.7, "cpu", torch)
    pols = [cl.Policy("a", 0, 1.0, 0.01, "line", 5, True), cl.Policy("b", 1, 1.25, 1.0,
            "square", 3, False), cl.Policy("c", 0, 1.0, 0.01, "walk", 4, True)]
    cands = torch.zeros((3, n, 8, 2), dtype=torch.long)
    both = cl.replay(frame, pols, cands, 1, today, torch.full((n,), 20.0), price, torch)
    for k, p in enumerate(pols):
        one = cl.replay(frame, [p], cands[k:k + 1], 1, today, torch.full((n,), 20.0), price,
                        torch)
        for key in ("mv", "sad", "cost", "fell"):
            assert torch.equal(both[key][k], one[key][0]), (p.name, key)


def test_upward_options_never_worse_and_cost_more():
    src, ref = shifted()
    frame = cl.Frame(cl.merge4(cl.surface(src, ref, torch), torch), torch)
    n = frame.rows * frame.cols
    today = torch.tensor([[5, 2]]).repeat(n, 1)
    price = cl.Pricing(14.7, "cpu", torch)
    base = cl.Policy("b", 0, 1.25, 1.0, "walk", 2, False)
    up = cl.Policy("u", 0, cl.ALWAYS, 1.0, "walk", 2, False, start_steps=2, second=True)
    cands = torch.zeros((2, n, 8, 2), dtype=torch.long)
    r = cl.replay(frame, [base, up], cands, 1, today, torch.full((n,), 20.0), price, torch)
    j = price.j(r["sad"], r["mv"], cl.mvp_of(r["mv"], frame.rows, frame.cols, torch))
    assert j[1].sum() <= j[0].sum()
    assert r["cost"][1].sum() > r["cost"][0].sum()


def test_fallback_is_charged_per_superblock():
    class F:
        rows, cols = 4, 8                      # two superblocks side by side
    n = 32
    cost = torch.zeros((1, n))
    charged = torch.zeros((1, n))
    fell = torch.zeros((1, n), dtype=torch.bool)
    fell[0, 0] = True                          # one block of the left superblock
    charged[0, 0] = 2.0
    cost[0, 0] = 2.0
    last = torch.full((n,), 2.0)               # 2 a block: 32 for a whole superblock
    out = cl.per_superblock_fallback(cost, charged, fell, last, F, torch)
    left = [y * 8 + x for y in range(4) for x in range(4)]
    assert torch.allclose(out[0, left], torch.full((16,), 2.0))
    assert out[0].sum().item() == 32.0
