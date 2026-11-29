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


def test_a_preset_call_needs_a_move_past_the_threshold(monkeypatch):
    monkeypatch.setattr(fastfront, "family_k", lambda family: 0.2)
    still = fastfront.preset_row({"a": (0.001, 0.0)}, "nanocodec-av1@fast")
    worse = fastfront.preset_row({"a": (0.0, 0.05)}, "nanocodec-av1@fast")
    assert still["call"] == fastfront.NEUTRAL and worse["call"] == fastfront.BACK


def test_build_jobs_swap_only_the_binary_and_interleave_builds(tmp_path):
    binary = tmp_path / "nanocodec"
    binary.write_bytes(b"x")
    template = {"id": "t", "family": "nanocodec-av1@fast~2026-11-28", "input": "clip",
                "rung": 300, "argv": ["{BIN}/nanocodec-042fd9eb1", "encode", "--x"],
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
                "rung": 300, "argv": ["{BIN}/nanocodec-042fd9eb1", "encode"],
                "base_family": "nanocodec-av1@fast", "single_key": False, "expected_s": 1.0}
    key = "a" * 40 + fastfront.SETTINGS_SEP + "b" * 40
    builds = {key: {"commit": "a" * 40, "binary": binary,
                    "params": {"nanocodec-av1@fast": ["x.y=1"]}}}
    job, = fastfront.build_jobs([template], builds, "run")
    assert job["family"] == "nanocodec-av1@fast~" + "a" * 12 + "-at-" + "b" * 9
    assert job["argv"] == ["{BIN}/nanocodec-" + "a" * 12, "encode", "--param", "x.y=1"]
