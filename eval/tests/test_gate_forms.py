"""The gate-form classifier: truths, scores and the operating point on synthetic blocks."""

import numpy as np

from nceval import gate_forms


def synthetic(clip: str, family: str, step: float, ref_sse: int) -> gate_forms.Blocks:
    rows, cols = 2, 2
    within = np.zeros((1, rows, cols, 8, 9), np.int32)
    within[0, :, :, gate_forms.ZERO, 0] = [[256, 256 * 8], [256 * 2, 256 * 30]]
    record = {"clip": clip, "content_class": "static", "codec": "h264", "rung": 300,
              "frame_index": np.array([0, 1]), "frame_step": np.array([step, step]),
              "frame_lambda": np.array([16.0, 16.0]), "frame_noise_sigma": np.array([1.0, 1.0]),
              "mb_coded_sse": np.full((2, rows, cols), ref_sse, np.uint32)}
    oracle = {"within": within, "frame": np.full((1, rows, cols), 1),
              "distance": np.full((1, rows, cols), 1),
              "candidates": np.zeros((1, rows, cols, 8, 2), np.int32),
              "best": np.array([[[256, 256], [256, 256]]], np.int32),
              "best_mv": np.ones((1, rows, cols, 2), np.int32),
              "gated": np.array([[[0.1, 0.4], [0.2, 3.0]]])}
    return gate_forms.clip_blocks(record, oracle, family)


def test_truths_follow_the_oracle_and_the_reference_error():
    b = synthetic("a", "fa", step=8.0, ref_sse=256)  # reference MSE 1 <= 64/12: refined
    assert b.zero_good.tolist() == [True, False, False, False]
    assert b.static.tolist() == b.zero_good.tolist()
    coarse = synthetic("b", "fb", step=2.0, ref_sse=256 * 4)  # MSE 4 > 4/12: not refined
    assert not coarse.static.any() and np.isinf(coarse.scores["refined"]).all()
    assert np.allclose(b.scores["recon/step"], np.array([1, 8, 2, 30]) / 8.0)


def test_the_operating_point_respects_the_loss_budget_and_metrics_count_blocks():
    blocks = [synthetic("a", "fa", 8.0, 256), synthetic("b", "fb", 8.0, 256)]
    t = gate_forms.operating_point(blocks, "recon", 0.0)
    m = gate_forms.metrics(blocks, "recon", t)
    assert m["loss_pct"] == 0.0 and 0.0 < m["called"] <= 0.25 + 1e-9
    assert m["zero_good_precision"] == 1.0
    lines = gate_forms.report(blocks * 4, "seed", 0.01)
    assert lines[0].startswith("WARNING") and any(line.lstrip().startswith("scene:") for line in lines)
    assert any("main (scene < 0.5)" in line for line in lines)


def test_vector_bits_grow_with_the_difference():
    zero = np.zeros((3, 2))
    bits = gate_forms.vector_bits(np.array([[0, 0], [1, 0], [8, 0]]), zero)
    assert bits[0] == 2 and bits[0] < bits[1] < bits[2]
