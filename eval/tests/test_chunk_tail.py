"""tools/dev/chunk_tail.py: the tail-first verdict (a catastrophic cell fails whatever the mean)."""
import sys
from pathlib import Path

import pytest

REPO = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO / "tools" / "dev"))
import chunk_tail  # noqa: E402


def cell(clip, score, klass="pan", where="av1@faster"):
    return {"clip": clip, "class": klass, "cell": where, "score": score}


def test_one_catastrophic_cell_fails_a_chunk_with_a_good_mean():
    cells = [cell(f"c{i}", -2.0) for i in range(50)] + [cell("bad", 10.6)]
    v = chunk_tail.verdict(cells)
    assert v["verdict"] == "FAIL"
    assert [c["clip"] for c in v["catastrophic"]] == ["bad"]


def test_two_severe_cells_of_one_clip_or_one_class_fail():
    same_clip = [cell("x", 6.0, "pan"), cell("x", 5.5, "crowd", "h264@fast")]
    assert chunk_tail.verdict(same_clip)["verdict"] == "FAIL"
    same_class = [cell("x", 6.0, "pan"), cell("y", 5.5, "pan")]
    assert "class pan" in chunk_tail.verdict(same_class)["clustered"]
    apart = [cell("x", 6.0, "pan"), cell("y", 5.5, "crowd")]
    assert chunk_tail.verdict(apart)["verdict"] == "WARN"


def test_an_unknown_class_groups_nothing():
    cells = [cell("x", 6.0, ""), cell("y", 5.5, "")]
    assert chunk_tail.verdict(cells)["verdict"] == "WARN"


def test_small_losses_warn_and_none_pass():
    assert chunk_tail.verdict([cell("x", 3.5)])["verdict"] == "WARN"
    assert chunk_tail.verdict([cell("x", 2.9), cell("y", -8.0)])["verdict"] == "PASS"


def test_the_tail_counts_each_band_both_ways():
    t = chunk_tail.tail_lines([-11.0, -4.0, 0.0, 4.0, 6.0, 12.0])
    assert (t["worse_3"], t["worse_5"], t["worse_10"]) == (3, 2, 1)
    assert (t["better_3"], t["better_5"], t["better_10"]) == (2, 1, 1)
    assert t["max"] == 12.0


def test_a_point_on_the_base_curve_costs_nothing_and_a_dearer_one_shows():
    base = [(100.0, {"psnr_yuv": 30.0}), (200.0, {"psnr_yuv": 33.0}), (400.0, {"psnr_yuv": 36.0})]
    same = chunk_tail.point_deltas(base, [(200.0, {"psnr_yuv": 33.0})])
    assert same == [pytest.approx(0.0, abs=1e-9)]
    dearer = chunk_tail.point_deltas(base, [(220.0, {"psnr_yuv": 33.0})])
    assert dearer[0] == pytest.approx(10.0)
    outside = chunk_tail.point_deltas(base, [(50.0, {"psnr_yuv": 20.0})])
    assert outside == []


def test_under_covered_classes_are_flagged():
    flags = chunk_tail.coverage({"drone": 5, "pan": 10})
    assert flags["pan"] == "ok"
    assert "under-covered" in flags["drone"]


def test_curve_check_cells_take_the_paired_change_and_the_named_class():
    result = {"families": {"nanocodec-h264@medium": {"clips": {
        "ho_wm_drone_x_y": {"paired": 14.6}, "ho_vcd2_abc": {"paired": None}}}}}
    cells = chunk_tail.curvecheck_cells(result, "h264")
    assert cells == [{"clip": "ho_wm_drone_x_y", "class": "drone", "cell": "h264@medium",
                      "codec": "h264", "score": 14.6}]
