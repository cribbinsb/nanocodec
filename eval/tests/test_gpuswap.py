"""Blue-green swaps of the VMAFx build (nceval.gpuswap, gpuserve.CURRENT_BUILD)."""

from pathlib import Path

import pytest

from nceval import gpuserve, gpuswap, metrics
from nceval.config import Paths


def executable(path: Path) -> Path:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text("#!/bin/sh\n")
    path.chmod(0o755)
    return path


def test_new_points_follow_the_pointer_unless_nc_vmafx_pins_a_build(tmp_path, monkeypatch):
    monkeypatch.delenv(metrics.VMAFX_ENV, raising=False)
    paths = Paths(data_root=tmp_path, anchors=tmp_path, nanocodec_bin=tmp_path)
    default = executable(tmp_path / metrics.VMAFX_DEFAULT)
    assert metrics.vmafx_tool(paths) == default
    blue, green = executable(tmp_path / "blue" / "vmaf"), executable(tmp_path / "green" / "vmaf")
    gpuserve.set_current_tool(tmp_path, blue)
    assert metrics.vmafx_tool(paths) == blue
    gpuserve.set_current_tool(tmp_path, green)  # a running job's next point moves
    assert metrics.vmafx_tool(paths) == green
    monkeypatch.setenv(metrics.VMAFX_ENV, str(blue))
    assert metrics.vmafx_tool(paths) == blue


def test_only_timing_and_provenance_may_differ():
    report = {"fps": 1.0, "wall_fps": 1.0, "provenance": {"a": 1}, "frames": [{"x": 1.5}],
              "pooled_metrics": {}, "aggregate_metrics": {}, "feature_backends": []}
    assert gpuswap.differences(report, {**report, "fps": 2.0, "provenance": {}}) == []
    assert gpuswap.differences(report, {**report, "frames": [{"x": 1.5000001}]}) == ["frames"]


def test_the_synthetic_sample_is_deterministic(tmp_path):
    (tmp_path / "a").mkdir()
    (tmp_path / "b").mkdir()
    first, second = gpuswap.synthetic_pair(tmp_path / "a"), gpuswap.synthetic_pair(tmp_path / "b")
    assert first.frames == gpuswap.SYNTHETIC_FRAMES
    assert first.reference.read_bytes() == second.reference.read_bytes()
    assert first.distorted.read_bytes() == second.distorted.read_bytes()
    assert first.reference.read_bytes() != first.distorted.read_bytes()


def test_a_swap_is_refused_before_the_pointer_moves_when_scores_differ(tmp_path, monkeypatch):
    monkeypatch.delenv(metrics.VMAFX_ENV, raising=False)
    paths = Paths(data_root=tmp_path, anchors=tmp_path, nanocodec_bin=tmp_path)
    executable(tmp_path / metrics.VMAFX_DEFAULT)
    new = executable(tmp_path / "green" / "vmaf")
    monkeypatch.setattr(gpuserve, "tool_generation", lambda tool: 10)

    def fake_score(command, pair, paths, report):
        return {"frames": [{"v": 2.0 if command[0] == str(new.resolve()) else 1.0}]}
    monkeypatch.setattr(gpuswap, "score", fake_score)
    with pytest.raises(gpuswap.NotIdentical):
        gpuswap.swap(new, [], paths)
    assert gpuserve.current_tool(tmp_path) is None


def test_a_swap_to_another_generation_needs_allow_drain(tmp_path, monkeypatch):
    monkeypatch.delenv(metrics.VMAFX_ENV, raising=False)
    paths = Paths(data_root=tmp_path, anchors=tmp_path, nanocodec_bin=tmp_path)
    old = executable(tmp_path / metrics.VMAFX_DEFAULT)
    new = executable(tmp_path / "green" / "vmaf")
    monkeypatch.setattr(gpuserve, "tool_generation",
                        lambda tool: 11 if tool == new.resolve() else 10)
    monkeypatch.setattr(gpuswap, "score", lambda command, pair, paths, report: {"frames": []})
    with pytest.raises(RuntimeError, match="--allow-drain"):
        gpuswap.swap(new, [], paths)
    assert old.exists() and gpuserve.current_tool(tmp_path) is None
    assert "new points now score on" in gpuswap.swap(new, [], paths, allow_drain=True)
    assert gpuserve.current_tool(tmp_path) == new.resolve()
