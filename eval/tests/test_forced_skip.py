"""tools/dev/forced_skip.py and forced_skip_fit.py: the masks keep their blocks apart and
within the eligible ones, masks 1 and 2 are disjoint, the mask file reads back as written, the
position history counts frames since a residual, and the regression recovers known costs."""
import sys
from pathlib import Path

import numpy as np

REPO = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO / "tools" / "dev"))
sys.path.insert(0, str(REPO / "tools" / "bench"))

import forced_skip  # noqa: E402
import forced_skip_fit  # noqa: E402


def features(frames=20, cols=12, rows=8, seed=1) -> dict:
    """A synthetic encode's block properties: every block of every frame."""
    rng = np.random.default_rng(seed)
    f, y, x = np.meshgrid(np.arange(1, frames + 1), np.arange(rows), np.arange(cols),
                          indexing="ij")
    n = f.size
    return {"frame": f.ravel().astype(np.int16), "mbx": x.ravel().astype(np.int16),
            "mby": y.ravel().astype(np.int16), "skipped": rng.random(n) < 0.3,
            "qp_offset": np.zeros(n, np.int16), "ratio": rng.exponential(3, n),
            "hadamard": rng.random(n) < 0.5, "moving": rng.random(n) < 0.4,
            "age": rng.integers(0, 30, n).astype(float),
            "horizon": rng.integers(0, 40, n).astype(float), "refines": rng.random(n) < 0.2}


def test_masks_are_separated_eligible_and_disjoint():
    feats = features()
    masks = forced_skip.make_masks(feats, masks=4, density=0.05, seed=7)
    ok = forced_skip.eligible(feats)
    assert set(masks) == {"null", "m1", "m2", "m3", "m4", "u12"}
    assert not np.intersect1d(masks["m1"], masks["m2"]).size
    assert np.array_equal(masks["u12"], np.union1d(masks["m1"], masks["m2"]))
    for arm, rows in masks.items():
        assert ok[rows].all()
        if arm == "u12":
            continue
        for i in rows:
            near = rows[(np.abs(feats["frame"][rows].astype(int) - feats["frame"][i])
                         <= forced_skip.SEPARATION_FRAMES)
                        & (np.abs(feats["mbx"][rows].astype(int) - feats["mbx"][i]) <= 1)
                        & (np.abs(feats["mby"][rows].astype(int) - feats["mby"][i]) <= 1)]
            assert list(near) == [i]
    # the union is separated too: m2 was drawn around m1
    union = masks["u12"]
    key = feats["frame"][union].astype(int) * 10000 + feats["mby"][union] * 100 \
        + feats["mbx"][union]
    assert np.unique(key).size == union.size


def test_mask_text_lists_blocks_by_frame_in_luma_samples():
    feats = features(frames=3, cols=4, rows=2)
    text = forced_skip.mask_text(feats, np.array([0, 1, 9]))
    assert text.startswith("frame 1\n0 0\n16 0\n")
    assert "frame 2\n16 0\n" in text


def test_position_history_counts_frames_since_a_residual():
    # one position, frames 1..5: residual on 1 and 4
    rows = {"frame": np.arange(1, 6), "x": np.zeros(5, int), "y": np.zeros(5, int),
            "no_residual": np.array([False, True, True, False, True]),
            "intra": np.zeros(5, bool), "qp": np.array([30, 30, 30, 28, 30])}
    age, dqp, horizon = forced_skip.position_history(rows)
    assert list(age) == [0, 0, 1, 2, 0]
    assert list(horizon) == [2, 1, 0, 1, 0]
    assert dqp[4] == -2


def test_the_regression_recovers_known_costs():
    rng = np.random.default_rng(3)
    model = "main"
    k = len(forced_skip_fit.design_columns(model))
    truth = rng.normal(0, 1, k)
    rows, clips = [], {}
    for c in range(60):
        clips[f"c{c}"] = {"family": f"f{c}"}
        for arm in range(6):
            x = rng.random(k)
            rows.append((f"c{c}", f"m{arm}", x, float(x @ truth)))
    beta = forced_skip_fit.fit_costs(rows, clips, None)
    assert np.allclose(beta, truth, atol=1e-8)


def test_every_histogram_cell_has_its_bins():
    bins = forced_skip_fit.cell_bins()
    index = forced_skip.cell_index(bins)
    assert np.array_equal(index, np.arange(forced_skip.histogram_cells()))


def synthetic_clip(rng, truth: np.ndarray, model: str) -> dict:
    """One clip's two rung records whose arms' dJ follow `truth` exactly."""
    cells = forced_skip.histogram_cells()
    bins = forced_skip_fit.cell_bins()
    cost = forced_skip_fit.row_design(bins, model) @ truth
    rungs = {}
    for rung in (300, 800):
        n = 400
        feats = features(frames=10, cols=10, rows=4, seed=int(rng.integers(1 << 30)))
        rows = rng.choice(feats["frame"].size, n, replace=False)
        forced = {k: v[rows] for k, v in feats.items()}
        arms = ["m1", "m2", "m3", "m4"]
        member = rng.random((n, len(arms))) < 0.3
        new = rng.integers(0, 20, cells).astype(float)
        rungs[rung] = {**{f"forced_{k}": v for k, v in forced.items()},
                       "arms": np.array(arms), "forced_arms": member,
                       "applied_arms": np.array([]), "applied": np.zeros(0),
                       "blocks": np.array(4000), "hist_new": new,
                       "frame_sse": np.zeros(0), "frame_bytes": np.zeros(0),
                       "log_arms": np.array([]), "eligible": np.array(3000)}
    return {"rungs": rungs}, cost


def test_the_cross_fit_predicts_the_test_on_change_from_forced_arms():
    rng = np.random.default_rng(5)
    model = "main"
    truth = rng.normal(0.5, 0.2, len(forced_skip_fit.design_columns(model)))
    clips = {}
    for c in range(40):
        line, cost = synthetic_clip(rng, truth, model)
        shares = [forced_skip_fit.forced_shares(d, model) for d in line["rungs"].values()]
        line["dj"] = {arm: float(np.mean([s[arm] for s in shares], axis=0) @ truth)
                      for arm in shares[0]}
        line["dj"]["on"] = float(np.mean([d["hist_new"] @ cost / float(d["blocks"]) * 100
                                          for d in line["rungs"].values()]))
        line["family"], line["class"] = f"f{c}", "x"
        clips[f"c{c}"] = line
    from nceval import refit_forced_skip
    fit, _ = refit_forced_skip.tools()
    predicted = refit_forced_skip.cross_predictions(fit, clips)
    for clip, line in clips.items():
        assert abs(predicted[clip] - line["dj"]["on"]) < 1e-6 * max(1.0, abs(line["dj"]["on"]))
