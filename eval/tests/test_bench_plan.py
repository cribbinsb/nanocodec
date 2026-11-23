"""tools/bench/plan.py: the BP-3 ladder, NTSC rates, record commands and the sealed-set refusal."""
import json
import subprocess
import sys
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO / "tools" / "bench"))
import plan  # noqa: E402


def test_sub_linear_ladder_matches_the_owners_examples():
    top = {(1920, 1080, "30/1"): 2205, (1920, 1080, "60/1"): 3118, (1280, 720, "60/1"): 1697,
           (640, 360, "30/1"): 424, (480, 270, "30/1"): 276, (1280, 720, "30/1"): 1200}
    for (w, h, fps), kbps in top.items():
        assert plan.scaled_kbps(1200, {"width": w, "height": h, "fps": fps}) == kbps


def test_ntsc_rates_are_normalised_for_every_encoder():
    assert plan.frame_rate("2997/100") == (30000, 1001)
    assert plan.frame_rate("2997/125") == (24000, 1001)
    assert plan.frame_rate("25/1") == (25, 1)
    assert plan.frame_rate(25.0) == (25, 1)
    assert plan.frame_rate(29.97) == (30000, 1001)


def test_jobs_come_from_the_record_and_respect_the_source_cap():
    clips = [{"name": "c", "width": 640, "height": 360, "fps": "30/1", "source_kbps": 700}]
    jobs = plan.plan(clips, ["x264-medium", "nanocodec-av1@medium"], "cbr", list(plan.HEADLINE_720P30),
                     150, 300)
    assert {j["kbps"] for j in jobs} == {106, 177, 283}  # 424 kbps is over half the 700 kbps source
    assert all(j["argv"][0].startswith("{BIN}/") for j in jobs)


def test_sealed_run_refuses_clips_seen_in_design(tmp_path):
    seen = json.loads((REPO / "eval/clipset/sealed_exclusions.json").read_text())["clips"][0]["name"]
    clips = tmp_path / "clips.json"
    clips.write_text(json.dumps([{"name": seen, "width": 640, "height": 360, "fps": "30/1"}]))
    run = subprocess.run([sys.executable, str(REPO / "tools/bench/plan.py"), "--clips", str(clips),
                          "--out", str(tmp_path / "jobs.json"), "--sealed"], capture_output=True, text=True)
    assert run.returncode != 0 and "refused" in run.stderr + run.stdout
