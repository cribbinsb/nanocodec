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
    cells, missing, _ = chunk_tail.curvecheck_cells(result, "h264")
    assert cells == [{"clip": "ho_wm_drone_x_y", "class": "drone", "cell": "h264@medium",
                      "codec": "h264", "score": 14.6, "measure": "legacy paired"}]
    assert list(missing) == ["h264@medium ho_vcd2_abc"]


def test_zero_usable_pairs_is_incomplete_not_pass():
    result = {"families": {"nanocodec-h264@slow": {"clips": {
        "ho_wm_drone_x_y": {"paired": None, "verdict": "within"}}}}, "expected_clips": 1}
    cells, missing, _ = chunk_tail.curvecheck_cells(result, "h264")
    v = chunk_tail.complete_verdict(cells, missing)
    assert v["verdict"] == "INCOMPLETE"
    assert (v["resolved"], v["expected"]) == (0, 1)


def test_a_good_pair_beside_an_unresolved_one_is_incomplete():
    result = {"families": {
        "nanocodec-h264@slow": {"clips": {"a": {"paired": -1.0}}},
        "nanocodec-h264@fast": {"clips": {"b": {"paired": float("nan")}},
                                "main_missing": ["c"]}}, "expected_clips": 2}
    cells, missing, _ = chunk_tail.curvecheck_cells(result, "h264")
    v = chunk_tail.complete_verdict(cells, missing)
    assert v["verdict"] == "INCOMPLETE"
    assert set(missing) == {"h264@fast b", "h264@fast c"}


def test_an_established_fail_stands_beside_unresolved_pairs():
    cells = [{"clip": "a", "class": "", "cell": "h264@slow", "score": 12.0}]
    v = chunk_tail.complete_verdict(cells, {"h264@fast b": "main missing"})
    assert v["verdict"] == "FAIL"


def test_no_family_at_all_is_unresolved():
    cells, missing, _ = chunk_tail.curvecheck_cells({"families": {}}, "av1")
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
    cells, missing, _ = chunk_tail.curvecheck_cells(full(UNPLACED), "av1", identical)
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


def test_a_family_with_no_rows_against_an_expected_count_is_incomplete():
    cells, missing, _ = chunk_tail.curvecheck_cells(
        full({"nanocodec-h264@slow": {"clips": {}}}, expected=252), "h264")
    assert chunk_tail.complete_verdict(cells, missing)["verdict"] == "INCOMPLETE"


def test_fewer_rows_than_expected_is_incomplete():
    families = {"nanocodec-h264@slow": {"clips": {"a": {"paired": 0.0}}}}
    cells, missing, _ = chunk_tail.curvecheck_cells(full(families, expected=2), "h264")
    assert chunk_tail.complete_verdict(cells, missing)["verdict"] == "INCOMPLETE"


def test_a_result_without_its_expected_count_is_not_the_full_result():
    result = {"families": {"nanocodec-h264@slow": {"clips": {"a": {"paired": 0.0}}}}}
    cells, missing, _ = chunk_tail.curvecheck_cells(result, "h264")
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


def direct(clips, expected=None):
    """A direct-pair (guard curve check) result: one family, `clips` {name: (coded rungs, pairs)}."""
    return full({"nanocodec-h264@fast": {"clips": {
        name: {"paired": None, "points": [{"rung": r} for r in rungs], "paired_points": pairs}
        for name, (rungs, pairs) in clips.items()}}}, expected)


def pair(rung, j=None, low=None, high=None, identical=False):
    return {"rung": rung, "j": j, "low": low, "high": high, "identical": identical}


def run_command(tmp_path, result, name="r"):
    import json
    import chunk_eval
    path = tmp_path / f"{name}.json"
    path.write_text(json.dumps({**result, "run": str(tmp_path / "no-run")}))
    return chunk_eval.curvetail([Path(f"h264={path}")])


def test_an_estimate_above_the_limit_with_a_null_scalar_is_a_fail(tmp_path):
    result = direct({"waterfall": ([800], [pair(800, j=13.53, low=13.53, high=13.53)])})
    with pytest.raises(SystemExit, match="FAIL"):
        run_command(tmp_path, result)
    cells, missing, _ = chunk_tail.curvecheck_cells(result, "h264")
    assert missing == {} and cells[0]["score"] == 13.53 and cells[0]["measure"] == "estimate"


def test_a_proven_lower_bound_above_the_limit_fails_beside_unknown_rungs():
    result = direct({"w": ([300, 800], [pair(800, low=13.5)])})
    cells, missing, _ = chunk_tail.curvecheck_cells(result, "h264")
    assert chunk_tail.complete_verdict(cells, missing)["verdict"] == "FAIL"


def test_a_partly_reported_identity_stays_unresolved(tmp_path):
    result = direct({"c": ([300, 800], [pair(300, identical=True)])})
    with pytest.raises(SystemExit, match="INCOMPLETE"):
        run_command(tmp_path, result)


def test_bounds_resolve_within_and_a_straddling_bound_stays_unresolved():
    result = direct({"within": ([1200], [pair(1200, high=1.26)]),
                     "straddle": ([1200], [pair(1200, high=4.0)]),
                     "same": ([300, 800], [pair(300, identical=True), pair(800, identical=True)])})
    cells, missing, _ = chunk_tail.curvecheck_cells(result, "h264")
    by = {c["clip"]: c for c in cells}
    assert by["within"]["measure"] == "bound <=" and by["within"]["score"] == 1.26
    assert by["same"]["identical"] and by["same"]["score"] == 0.0
    assert list(missing) == ["h264@fast straddle"]


def test_the_worst_rung_is_the_cell():
    result = direct({"c": ([300, 800], [pair(300, j=-1.0), pair(800, j=4.2)])})
    cells, _, _ = chunk_tail.curvecheck_cells(result, "h264")
    assert cells[0]["score"] == 4.2


def test_a_printed_fail_exits_non_zero_from_the_shell(tmp_path):
    import json
    import subprocess
    path = tmp_path / "fail.json"
    path.write_text(json.dumps({**direct({"w": ([800], [pair(800, j=12.0)])}),
                                "run": str(tmp_path / "no-run")}))
    done = subprocess.run([sys.executable, str(REPO / "tools" / "dev" / "chunk_eval.py"),
                           "curvetail", f"h264={path}"], capture_output=True, text=True)
    assert done.returncode != 0 and "TAIL VERDICT: FAIL" in done.stdout


def test_the_headline_prints_the_declared_total(tmp_path, capsys):
    with pytest.raises(SystemExit):
        run_command(tmp_path, full({"nanocodec-h264@slow": {"clips": {}}}, expected=252))
    assert "0 of 252 declared observations" in capsys.readouterr().out


def test_a_non_finite_estimate_is_not_evidence_from_the_shell(tmp_path):
    import json
    import subprocess
    path = tmp_path / "nan.json"
    result = direct({"c": ([800], [pair(800, j=float("nan"))])})
    path.write_text(json.dumps({**result, "run": str(tmp_path / "no-run")}))
    done = subprocess.run([sys.executable, str(REPO / "tools" / "dev" / "chunk_eval.py"),
                           "curvetail", f"h264={path}"], capture_output=True, text=True)
    assert done.returncode != 0 and "TAIL VERDICT: INCOMPLETE" in done.stdout
    assert "0 of 1 declared" in done.stdout


def test_malformed_bounds_leave_the_rung_unresolved():
    for bad in (pair(800, low=2.0, high=1.0), pair(800, j=4.0, low=0.0, high=1.0),
                pair(800, high=float("inf"))):
        cells, missing, _ = chunk_tail.curvecheck_cells(direct({"c": ([800], [bad])}), "h264")
        assert cells == [] and list(missing) == ["h264@fast c"]


def test_a_valid_fail_stands_beside_malformed_evidence():
    result = direct({"bad": ([800], [pair(800, j=float("nan"))]),
                     "breach": ([800], [pair(800, j=12.0, low=12.0, high=12.0)])})
    cells, missing, floors = chunk_tail.curvecheck_cells(result, "h264")
    assert chunk_tail.complete_verdict(cells, missing, floors=floors)["verdict"] == "FAIL"


def test_two_proven_severe_intervals_of_one_clip_fail_though_unresolved():
    result = full({
        "nanocodec-h264@fast": {"clips": {"c": {"paired": None, "points": [{"rung": 800}],
                                                "paired_points": [pair(800, low=6.0, high=8.0)]}}},
        "nanocodec-h264@slow": {"clips": {"c": {"paired": None, "points": [{"rung": 800}],
                                                "paired_points": [pair(800, low=7.0, high=9.0)]}}}})
    cells, missing, floors = chunk_tail.curvecheck_cells(result, "h264")
    assert cells == [] and len(missing) == 2 and len(floors) == 2
    assert chunk_tail.complete_verdict(cells, missing, floors=floors)["verdict"] == "FAIL"
