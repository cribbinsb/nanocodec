"""devscreen's launch price: an adoption screen's arm costs what its rung's recent arms cost
on the pools (2026-11-30: a flat ~$1.20 priced every one-arm screen, whatever the rung)."""
import argparse
import json
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "tools" / "bench"))
import devpool  # noqa: E402
import devscreen  # noqa: E402


def make_run(runs: Path, name: str, series: str, walls: list[float]) -> None:
    run = runs / f"{name}-{series}"
    box = run / "series" / series / "box0-010101-0"
    box.mkdir(parents=True)
    jobs = [{"id": f"{name}/job{i}"} for i in range(len(walls))]
    (run / "jobs.json").write_text(json.dumps(jobs))
    records = [{"id": j["id"], "wall_s": w} for j, w in zip(jobs, walls)]
    records.append({"id": "reference|x264", "wall_s": 1000.0})  # the box's, not the run's
    (box / "encodes.jsonl").write_text("".join(json.dumps(r) + "\n" for r in records))


def usd(seconds: float, series: str) -> float:
    return seconds / 3600 * devpool.JOB_WALL_OVERHEAD * devpool.BOX_USD_PER_HOUR[series]


def test_an_arm_is_priced_from_its_rungs_measured_runs(tmp_path):
    make_run(tmp_path, "20261129-010101-av1-medium-aaaa0001", "c8i", [100.0, 200.0])
    make_run(tmp_path, "20261129-010101-av1-medium-aaaa0001", "c8g", [400.0])
    make_run(tmp_path, "20261129-010101-av1-medium-aaaa0001-s2", "c8i", [300.0])
    make_run(tmp_path, "20261129-010101-av1-medium-aaaa0001-s2-retry", "c8g", [50.0])
    make_run(tmp_path, "20261129-020202-av1-mediumx-bbbb0001", "c8i", [9999.0])  # another rung
    one = usd(600.0, "c8i") + usd(450.0, "c8g")
    assert abs(devscreen.measured_arm_usd("av1", "medium", tmp_path) - one) < 1e-9
    make_run(tmp_path, "20261129-030303-av1-medium-cccc0001", "c8i", [3600.0])
    two = usd(3600.0, "c8i")
    assert abs(devscreen.measured_arm_usd("av1", "medium", tmp_path) - (one + two) / 2) < 1e-9
    assert devscreen.measured_arm_usd("av1", "slower", tmp_path) is None


def test_a_screen_without_measured_arms_keeps_the_flat_figure(tmp_path, monkeypatch):
    monkeypatch.setattr(devscreen, "RUNS", tmp_path)
    arms = [argparse.Namespace(preset="medium")]
    assert devscreen.screen_usd("av1", arms) == (devscreen.SEQUENTIAL_USD_PER_ARM
                                                 + devscreen.EXPECTED_USD)
