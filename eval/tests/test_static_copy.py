"""The static-copy predicate: evidence from a record and the precision-floored rule search."""

import numpy as np

from nceval import static_copy


def record(frames=6, rows=2, cols=4):
    copy = np.zeros((frames, rows, cols), bool)
    copy[:, :, :2] = True  # the left half is a still copy throughout
    zero = np.full((frames, rows, cols), 256 * 20, np.uint32)
    zero[:, :, :2] = 256  # 1 per sample there
    mv = np.zeros((frames, rows, cols, 2), np.int16)
    mv[:, :, 2:] = 8
    return {"clip": "c", "content_class": "static", "codec": "h264", "rung": 300,
            "frame_index": np.arange(frames), "frame_key": np.arange(frames) == 0,
            "frame_temporal_layer": np.zeros(frames, int),
            "frame_reference_distance": np.r_[0, np.ones(frames - 1, int)],
            "frame_step": np.full(frames, 16.0), "mb_zero_sad": zero,
            "mb_coded_sse": np.full((frames, rows, cols), 256, np.uint32),
            "mb_coded_copy": copy, "mb_coded_mv": mv,
            "mb_coded_residual": ~copy, "mb_coded_bits": np.full((frames, rows, cols), 30.0),
            "sb_frame": np.arange(frames), "sb_x": np.zeros(frames, int),
            "sb_y": np.zeros(frames, int), "sb_analysis_search": np.zeros((frames, 8), int)}


def test_evidence_and_a_perfect_rule_on_a_still_half():
    b = static_copy.clip_blocks(record(), "f")
    assert b.truth.size == 4 * 8 and b.truth.mean() == 0.5
    assert (b.features["persist"][b.truth] >= 2).all()
    rule = static_copy.fit([b])
    p, r, share = static_copy.score(rule, b.features, b.truth)
    assert p == 1.0 and r == 1.0 and share == 0.5
    assert static_copy.false_positive_lines([b], rule) == ["  false positives: none"]


def test_border_copies_look_outside_the_superblock_only():
    copy = np.zeros((8, 8), bool)
    copy[:, 3] = True  # the column just left of the second superblock column
    border = static_copy.border_copies(copy)
    assert border[0, 4] == 1 and border[5, 7] == 1 and border[0, 3] == 0 and border[0, 0] == 0
