"""tools/dev/mv_range.py: the exhaustive search finds a known translation, the windows around
the candidates hold what their radius reaches, and the report's tables add up."""
import sys
from pathlib import Path
from types import SimpleNamespace

import numpy as np
import pytest

REPO = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO / "tools" / "dev"))
torch = pytest.importorskip("torch")
import mv_range  # noqa: E402
import mv_range_report  # noqa: E402

H, W = 64, 128
SHIFT = (5, -3)  # the scene moves by (x, y): the block at p matches the reference at p - SHIFT


def frames():
    rng = np.random.default_rng(1)
    ref = rng.integers(0, 256, (H, W)).astype(np.int16)
    src = np.roll(ref, shift=(SHIFT[1], SHIFT[0]), axis=(0, 1))
    return src, ref


def test_the_search_finds_the_translation_and_the_windows_reach_it():
    src, ref = frames()
    rows, cols = H // mv_range.MB, W // mv_range.MB
    k = len(mv_range.CANDIDATES)
    cands = np.zeros((rows, cols, k, 2), np.int32)
    cands[:, :, mv_range.CANDIDATES.index("today")] = (-SHIFT[0], -SHIFT[1])
    found = mv_range.search(torch.as_tensor(src), torch.as_tensor(ref), cands, 1, torch)
    inner = (slice(1, rows - 1), slice(1, cols - 1))  # away from the wrapped edges
    assert (found["best"][inner] == 0).all()
    assert (found["best_mv"][inner] == (-SHIFT[0], -SHIFT[1])).all()
    zero = found["within"][..., mv_range.CANDIDATES.index("zero"), :]
    today = found["within"][..., mv_range.CANDIDATES.index("today"), :]
    reach = mv_range.RADII.index(8)  # 5 samples away: radius 4 misses it, 8 holds it
    assert (zero[inner][..., reach - 1] > 0).all()
    assert (zero[inner][..., reach] == 0).all()
    assert (today[inner][..., 0] == 0).all()
    # A larger window never does worse than a smaller one.
    assert (np.diff(found["within"], axis=-1) <= 0).all()


def test_the_report_counts_every_block():
    rows, cols, k, r = 2, 2, len(mv_range.CANDIDATES), len(mv_range.RADII)
    within = np.full((1, rows, cols, k, r), 100, np.int32)
    within[..., 0] = 120  # radius 0 is 20 % over the oracle, radius 1 is enough
    record = {
        "frame": np.ones((1, rows, cols)), "distance": np.ones((1, rows, cols), int),
        "layer": np.zeros((1, rows, cols)), "best": np.full((1, rows, cols), 100),
        "today_sad": np.full((1, rows, cols), 100), "gated": np.full((1, rows, cols), 0.5),
        "best_mv": np.zeros((1, rows, cols, 2), int),
        "candidates": np.zeros((1, rows, cols, k, 2), int), "within": within,
        "analysis": np.full((1, rows, cols, 8), 3), "content_class": "static", "clip": "c",
        "sb_best": np.full((1, 1, 1), 400), "hme_sad": np.full((1, 1, 1), 440),
        "sb_mv": np.zeros((1, 1, 1, 2), int)}
    out = mv_range_report.report([record], SimpleNamespace(json=None))
    pooled = out["pooled"]
    assert pooled["blocks"] == 4
    assert pooled["sad lost % by radius around the best free predictor"][0] == pytest.approx(20)
    assert pooled["radius needed around the best free predictor"][1] == pytest.approx(100)
    assert pooled["radius 2 enough | static zero check (gated SAD per pixel < 1)"][
        "precision %"] == pytest.approx(100)
    assert out["superblocks"]["HME centre SAD over the oracle %"] == pytest.approx(10)


def test_block_stats_are_each_16x16_blocks_error_and_spread():
    source = np.zeros((2, 32, 48), np.uint8)
    source[:, :16, :16] = np.arange(16, dtype=np.uint8)[None, :]  # one ramp block
    recon = source.copy()
    recon[1, 16:, 32:] = 3  # frame 1's bottom-right block is off by 3 everywhere
    sse, variance = mv_range.block_stats(source, recon)
    assert sse.shape == variance.shape == (2, 2, 3)
    assert sse[1, 1, 2] == 9 * 256 and sse.sum() == 9 * 256
    ramp = np.arange(16)
    assert variance[0, 0, 0] == 16 * ((ramp - ramp.mean()) ** 2).sum()
    assert variance[:, 1:, :].sum() == 0


def test_every_block_size_finds_the_translation():
    src, ref = frames()
    rows, cols = H // mv_range.MB, W // mv_range.MB
    cands = np.zeros((rows, cols, len(mv_range.CANDIDATES), 2), np.int32)
    sized = mv_range.search_sizes(
        torch.as_tensor(src), torch.as_tensor(ref),
        {s: mv_range.size_candidates(cands, s) for s in (8, 32, 64)}, 1, torch)
    for size, got in sized.items():
        r, c = got["best"].shape
        assert (got["best_mv"][1:r - 1, 1:c - 1] == (-SHIFT[0], -SHIFT[1])).all() or r <= 2
        assert got["within"].shape[2] == len(mv_range.SIZE_CANDIDATES[size])
    # 8x8 blocks away from the wrapped edges match exactly
    assert (sized[8]["best"][2:-2, 2:-2] == 0).all()


def test_coded_grid_marks_copies_residuals_and_vectors():
    leaf = {"frame": np.array([1, 1, 1]), "x": np.array([0, 32, 32]),
            "y": np.array([0, 0, 8]), "log2": np.array([[5, 5], [3, 3], [3, 3]]),
            "mode": np.array([1, 1, 4]), "skip": np.array([1, 0, 0]),
            "mv": np.array([[0, 0], [4, 0], [0, 0]]),
            "static_coded_bits": np.array([np.nan, 12.0, np.nan])}
    g = mv_range.coded_grid(leaf, 2, 2, 3)
    assert g["copy"][1, :2, :2].all() and not g["residual"][1, :2, :2].any()
    assert not g["copy"][1, 0, 2] and g["residual"][1, 0, 2]
    assert g["mv"][1, 0, 2].tolist() == [4, 0] and g["min_log2"][1, 0, 2] == 3
    assert g["bits"][1, 0, 2] == 12.0 and np.isnan(g["bits"][1, 0, 0])


def test_zero_sads_read_the_reference_reconstruction():
    source = np.full((2, 16, 32), 10, np.uint8)
    recon = np.full((2, 16, 32), 7, np.uint8)
    sads = mv_range.zero_sads(source, recon, np.array([-1, 0]))
    assert sads[0].sum() == 0 and sads[1].tolist() == [[3 * 256, 3 * 256]]
