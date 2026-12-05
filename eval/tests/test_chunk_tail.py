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
        "ho_wm_drone_x_y": {"paired": 14.6}, "ho_vcd2_abc": {"paired": None}}}},
        "expected_clips": 2}
    cells, missing = chunk_tail.curvecheck_cells(result, "h264")
    assert cells == [{"clip": "ho_wm_drone_x_y", "class": "drone", "cell": "h264@medium",
                      "codec": "h264", "score": 14.6}]
    assert list(missing) == ["h264@medium ho_vcd2_abc"]


def test_zero_usable_pairs_is_incomplete_not_pass():
    result = {"families": {"nanocodec-h264@slow": {"clips": {
        "ho_wm_drone_x_y": {"paired": None, "verdict": "within"}}}}, "expected_clips": 1}
    cells, missing = chunk_tail.curvecheck_cells(result, "h264")
    v = chunk_tail.complete_verdict(cells, missing)
    assert v["verdict"] == "INCOMPLETE"
    assert (v["resolved"], v["expected"]) == (0, 1)


def test_a_good_pair_beside_an_unresolved_one_is_incomplete():
    result = {"families": {
        "nanocodec-h264@slow": {"clips": {"a": {"paired": -1.0}}},
        "nanocodec-h264@fast": {"clips": {"b": {"paired": float("nan")}},
                                "main_missing": ["c"]}}, "expected_clips": 2}
    cells, missing = chunk_tail.curvecheck_cells(result, "h264")
    v = chunk_tail.complete_verdict(cells, missing)
    assert v["verdict"] == "INCOMPLETE"
    assert set(missing) == {"h264@fast b", "h264@fast c"}


def test_an_established_fail_stands_beside_unresolved_pairs():
    cells = [{"clip": "a", "class": "", "cell": "h264@slow", "score": 12.0}]
    v = chunk_tail.complete_verdict(cells, {"h264@fast b": "main missing"})
    assert v["verdict"] == "FAIL"


def test_no_family_at_all_is_unresolved():
    cells, missing = chunk_tail.curvecheck_cells({"families": {}}, "av1")
    assert cells == [] and missing


CAND, MAIN = "c" * 64, "m" * 64


def full(families, expected=None):
    rows = sum(len(f.get("clips", {})) for f in families.values())
    return {"families": families, "expected_clips": rows if expected is None else expected,
            "candidate_sha256": CAND, "main_sha256": MAIN}


def job(arm, rate):
    return {"id": f"run/nanocodec-av1@fast{arm}|clip1|cbr{rate}"}


def rec(arm, rate, sha, status=0, binary=None):
    return {"id": f"run/nanocodec-av1@fast{arm}|clip1|cbr{rate}", "status": status,
            "stream_sha256": sha, "binary_sha256": binary or (CAND if arm == "~cand" else MAIN)}


UNPLACED = {"nanocodec-av1@fast": {"clips": {"clip1": {"paired": None}}}}
JOBS = [job("~cand", 300), job("~main", 300), job("~cand", 500), job("~main", 500)]


def test_records_prove_identity_only_when_every_planned_rate_matches():
    encodes = [rec("~cand", 300, "a"), rec("~main", 300, "a"),
               rec("~cand", 500, "b"), rec("~main", 500, "b")]
    identical = chunk_tail.identical_pairs(full(UNPLACED), JOBS, encodes)
    assert identical == {("nanocodec-av1@fast", "clip1")}
    cells, missing = chunk_tail.curvecheck_cells(full(UNPLACED), "av1", identical)
    assert missing == {} and cells[0]["score"] == 0.0
    assert chunk_tail.identical_pairs(full(UNPLACED), JOBS, encodes[:3]) == set()


def test_a_failed_retry_after_an_identical_stream_leaves_the_pair_unresolved():
    encodes = [rec("~cand", 300, "a"), rec("~main", 300, "a"), rec("~cand", 500, "b"),
               rec("~main", 500, "b"), rec("~cand", 500, None, status=1)]
    assert chunk_tail.identical_pairs(full(UNPLACED), JOBS, encodes) == set()


def test_a_stream_from_another_binary_does_not_count():
    encodes = [rec("~cand", 300, "a", binary="x" * 64), rec("~main", 300, "a"),
               rec("~cand", 500, "b"), rec("~main", 500, "b")]
    assert chunk_tail.identical_pairs(full(UNPLACED), JOBS, encodes) == set()


def test_the_producers_identity_is_used_and_nothing_is_inferred_beside_it():
    families = {"nanocodec-av1@fast": {"clips": {
        "clip1": {"paired": None, "paired_points": [{"rung": 300, "identical": True}]},
        "clip2": {"paired": None, "paired_points": [{"rung": 300, "identical": False}]}}}}
    assert chunk_tail.identical_pairs(full(families), [], []) == {("nanocodec-av1@fast", "clip1")}


def test_a_family_with_no_rows_against_an_expected_count_is_incomplete():
    cells, missing = chunk_tail.curvecheck_cells(
        full({"nanocodec-h264@slow": {"clips": {}}}, expected=252), "h264")
    assert chunk_tail.complete_verdict(cells, missing)["verdict"] == "INCOMPLETE"


def test_fewer_rows_than_expected_is_incomplete():
    families = {"nanocodec-h264@slow": {"clips": {"a": {"paired": 0.0}}}}
    cells, missing = chunk_tail.curvecheck_cells(full(families, expected=2), "h264")
    assert chunk_tail.complete_verdict(cells, missing)["verdict"] == "INCOMPLETE"


def test_a_result_without_its_expected_count_is_not_the_full_result():
    result = {"families": {"nanocodec-h264@slow": {"clips": {"a": {"paired": 0.0}}}}}
    cells, missing = chunk_tail.curvecheck_cells(result, "h264")
    assert chunk_tail.complete_verdict(cells, missing)["verdict"] == "INCOMPLETE"


def test_the_command_fails_closed_on_both_fixtures(tmp_path):
    import json
    import chunk_eval
    for name, result in {
            "empty": full({"nanocodec-h264@slow": {"clips": {}}}, expected=252),
            "short": full({"nanocodec-h264@slow": {"clips": {"a": {"paired": 0.0}}}},
                          expected=2)}.items():
        path = tmp_path / f"{name}.json"
        path.write_text(json.dumps({**result, "run": str(tmp_path / "no-run")}))
        with pytest.raises(SystemExit, match="INCOMPLETE"):
            chunk_eval.curvetail([Path(f"h264={path}")])


def test_the_command_keeps_a_proven_fail_beside_missing_rows(tmp_path):
    import json
    import chunk_eval
    result = full({"nanocodec-h264@slow": {"clips": {"a": {"paired": 12.0}}}}, expected=3)
    path = tmp_path / "fail.json"
    path.write_text(json.dumps({**result, "run": str(tmp_path / "no-run")}))
    assert chunk_eval.curvetail([Path(f"h264={path}")])["verdict"] == "FAIL"
