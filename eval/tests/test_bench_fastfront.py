"""tools/bench/fastfront.py: the front's Pareto set and the gap between two fronts, the calls,
and the measured jobs (each a template job with only the build swapped, builds interleaved)."""
import sys
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO / "tools" / "bench"))
import fastfront  # noqa: E402


def test_pareto_keeps_only_points_no_other_beats_on_speed_and_j():
    points = [(1.0, -10.0), (2.0, -5.0), (1.5, -4.0), (0.5, -12.0)]
    assert fastfront.pareto(points) == [(0.5, -12.0), (1.0, -10.0), (2.0, -5.0)]


def test_front_gap_is_the_mean_j_difference_at_equal_speed():
    reference = [(0.0, -10.0), (1.0, -5.0)]
    better = [(0.0, -12.0), (1.0, -7.0)]
    assert abs(fastfront.front_gap(better, reference) + 2.0) < 1e-9
    assert fastfront.front_gap([(5.0, 0.0), (6.0, 1.0)], reference) is None


def test_a_preset_has_an_interval_over_clips_and_no_call_of_its_own(monkeypatch):
    monkeypatch.setattr(fastfront, "family_k", lambda family: 0.2)
    row = fastfront.preset_row({"a": (0.01, 0.0), "b": (-0.01, 0.0), "c": (0.0, 0.0)},
                               "nanocodec-av1@fast")
    assert row["low"] < row["score"] < row["high"] and "call" not in row


def test_a_short_clip_of_a_long_history_encode_is_coded_at_150_frames():
    job = {"frames": 600, "windows": [150, 600], "argv": ["x", "--frames", "600", "--y"]}
    short = fastfront.short_window(job)
    assert (short["frames"], short["windows"]) == (150, [150])
    assert short["argv"] == ["x", "--frames", "150", "--y"] and job["frames"] == 600


def test_only_a_front_whose_interval_excludes_zero_is_called_back():
    gap = lambda g, lo, hi, call: {"gap": g, "low": lo, "high": hi, "call": call}
    result = {"chips": {"c8i": {"042fd9eb1": {"fronts": {
        "av1": gap(0.8, 0.2, 1.4, fastfront.BACK), "hevc": gap(0.6, -0.1, 1.3,
                                                               fastfront.NEUTRAL),
        "all": gap(0.1, -0.3, 0.5, fastfront.NEUTRAL), "front": {}}}}}}
    [line] = fastfront.back_calls(result)
    assert line.startswith("c8i: av1 BACK +0.80 %")


def test_build_jobs_swap_only_the_binary_and_interleave_builds(tmp_path):
    binary = tmp_path / "nanocodec"
    binary.write_bytes(b"x")
    template = {"id": "t", "family": "nanocodec-av1@fast~2026-11-28", "input": "clip",
                "rung": 300, "codec": "av1", "planned_for": "042fd9eb1",
                "argv": ["{BIN}/nanocodec-042fd9eb1", "encode", "--x"],
                "base_family": "nanocodec-av1@fast", "single_key": False, "expected_s": 1.0}
    builds = {c * 40: {"commit": c * 40, "binary": binary} for c in "ab"}
    jobs = fastfront.build_jobs([template, {**template, "rung": 500}], builds, "run")
    assert [j["family"] for j in jobs] == ["nanocodec-av1@fast~" + c * 12 for c in "abba"]
    assert all(j["argv"][1:] == ["encode", "--x"] for j in jobs)
    assert len({j["unit"] for j in jobs}) == 1  # 4 s of work: one unit
    assert [j["unit_order"] for j in jobs] == [0, 1, 2, 3]
    slow = [{**template, "expected_s": 50.0}, {**template, "rung": 500, "expected_s": 50.0}]
    assert len({j["unit"] for j in fastfront.build_jobs(slow, builds, "run")}) == 2


def test_a_settings_build_keeps_its_binary_and_adds_its_parameters(tmp_path):
    binary = tmp_path / "nanocodec"
    binary.write_bytes(b"x")
    template = {"id": "t", "family": "nanocodec-av1@fast~2026-11-28", "input": "clip",
                "rung": 300, "codec": "av1", "planned_for": "042fd9eb1",
                "argv": ["{BIN}/nanocodec-042fd9eb1", "encode"],
                "base_family": "nanocodec-av1@fast", "single_key": False, "expected_s": 1.0}
    key = "a" * 40 + fastfront.SETTINGS_SEP + "b" * 40
    builds = {key: {"commit": "a" * 40, "binary": binary,
                    "params": {"nanocodec-av1@fast": ["x.y=1"]}}}
    job, = fastfront.build_jobs([template], builds, "run")
    assert job["family"] == "nanocodec-av1@fast~" + "a" * 12 + "-at-" + "b" * 9
    assert job["argv"] == ["{BIN}/nanocodec-" + "a" * 12, "encode", "--param", "x.y=1"]


def test_auto_measures_a_moved_main_against_its_last_build_and_alerts_on_back(tmp_path,
                                                                               monkeypatch):
    import argparse
    import json
    state = tmp_path / "auto.json"
    monkeypatch.setattr(fastfront, "AUTO_STATE", state)
    monkeypatch.setattr(fastfront.build_cache, "canonical", lambda c: c)
    monkeypatch.setattr(fastfront, "save", lambda result: tmp_path / "result.json")
    monkeypatch.setattr(fastfront, "describe", lambda result: "")
    runs, alerts = [], []
    monkeypatch.setattr(fastfront, "run", lambda a: runs.append(list(a.against or [])) or {})
    monkeypatch.setattr(fastfront, "back_calls", lambda result: ["c8i: av1 BACK"])
    monkeypatch.setattr(fastfront.heartbeat, "alert", lambda source, msg: alerts.append(msg))
    monkeypatch.setattr(fastfront, "other_runs_alive", lambda: [])
    monkeypatch.setattr(fastfront, "last_measured", lambda head: None)
    a = lambda commit: argparse.Namespace(commit=commit, against=None, justify=None)
    assert fastfront.auto(a("b" * 40)) == 1  # first run: against the default reference
    assert runs == [[]] and alerts and json.loads(state.read_text())["commit"] == "b" * 40
    assert fastfront.auto(a("b" * 40)) == 0 and len(runs) == 1  # main has not moved
    assert fastfront.auto(a("c" * 40)) == 0 and len(runs) == 1  # moved, but within the day
    stored = json.loads(state.read_text())
    stored["started"] = "2026-01-01T00:00:00+00:00"
    state.write_text(json.dumps(stored))
    fastfront.auto(a("c" * 40))
    assert runs[-1] == ["b" * 40]  # paired against the last build it measured


def test_auto_defers_to_manual_runs_in_flight_or_recent_and_pairs_with_their_build(
        tmp_path, monkeypatch):
    import argparse
    import json
    monkeypatch.setattr(fastfront, "AUTO_STATE", tmp_path / "auto.json")
    monkeypatch.setattr(fastfront, "RESULTS", tmp_path / "results")
    monkeypatch.setattr(fastfront.build_cache, "canonical", lambda c: c)
    monkeypatch.setattr(fastfront, "in_lineage", lambda commit, head: commit != "x" * 40)
    monkeypatch.setattr(fastfront, "save", lambda result: tmp_path / "r.json")
    monkeypatch.setattr(fastfront, "describe", lambda result: "")
    monkeypatch.setattr(fastfront, "back_calls", lambda result: [])
    runs = []
    monkeypatch.setattr(fastfront, "run", lambda a: runs.append(list(a.against or [])) or {})
    a = argparse.Namespace(commit="h" * 40, against=None, justify=None)
    monkeypatch.setattr(fastfront, "other_runs_alive", lambda: ["python3 fastfront.py --commit m"])
    assert fastfront.auto(a) == 0 and not runs  # a manual run in flight
    monkeypatch.setattr(fastfront, "other_runs_alive", lambda: [])
    (tmp_path / "results").mkdir()

    def result(name, commit, date, codecs="all"):
        (tmp_path / "results" / f"{name}.json").write_text(json.dumps(
            {"commit": commit, "date": date, "codecs": codecs}))
    now = fastfront.datetime.datetime.now(fastfront.datetime.timezone.utc)
    result("recent", "m" * 40, now.isoformat(timespec="seconds"))
    result("partial", "p" * 40, "2026-12-31T00:00:00+00:00", codecs=["h264"])
    result("other-line", "x" * 40, "2026-12-30T00:00:00+00:00")
    assert fastfront.auto(a) == 0 and not runs  # a manual whole-front run within 20 h
    result("recent", "m" * 40, "2026-01-01T00:00:00+00:00")
    fastfront.auto(a)
    assert runs == [["m" * 40]]  # paired against the manual run's build, not a partial one
