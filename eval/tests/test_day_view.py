"""tools/bench/day_view.py (a history day's points as our encoder's own run, for the main pages)
and preview_history.front_comparison (which day's front is best on a whole dataset)."""
import json
import math
import sys
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO / "tools" / "bench"))
import day_view  # noqa: E402
import preview_history  # noqa: E402

DAY = "2026-12-11"


def test_ids_lose_the_day_and_other_days_are_left_out():
    assert day_view.rename_id(f"nanocodec-av1@fast~{DAY}|clip|cbr300", DAY) == "nanocodec-av1@fast|clip|cbr300"
    assert day_view.rename_id("nanocodec-av1@fast~2026-12-10|clip|cbr300", DAY) is None
    assert day_view.rename_id("x264-medium|clip|cbr300", DAY) is None


def test_a_view_keeps_the_day_its_references_and_its_binary_digest(tmp_path):
    run = tmp_path / "bench-c8g"
    series = run / "series" / "c8g"
    (series / "box0").mkdir(parents=True)
    jobs = [{"id": f"nanocodec-h264@fast~{d}|clip|cbr300", "family": f"nanocodec-h264@fast~{d}",
             "argv": [f"{{BIN}}/nanocodec-{c}", "encode"]} for d, c in ((DAY, "a36"), ("2026-12-10", "de2"))]
    (run / "jobs.json").write_text(json.dumps(jobs))
    (run / "manifest.json").write_text(json.dumps(
        {"procedure_commit": "x", "binaries": {"nanocodec": "old", "nanocodec-a36": "new", "nanocodec-de2": "d",
                                               "x264": "y"}}))
    records = [{"box": "box0"}, {"id": "check-start-1|x264-medium|clip|cbr500", "family": "x264-medium"},
               {"id": jobs[0]["id"], "family": jobs[0]["family"], "stream_sha256": "s1"},
               {"id": jobs[1]["id"], "family": jobs[1]["family"], "stream_sha256": "s2"}]
    text = "".join(json.dumps(r) + "\n" for r in records)
    (series / "encodes.jsonl").write_text(text)
    (series / "box0" / "encodes.jsonl").write_text(text)
    (series / "scores.jsonl").write_text(json.dumps(records[2]) + "\n")
    out = tmp_path / "view"
    day_view.view([run], DAY, out)
    (job,) = json.loads((out / "jobs.json").read_text())
    assert job["family"] == "nanocodec-h264@fast" and job["argv"][0] == "{BIN}/nanocodec"
    binaries = json.loads((out / "manifest.json").read_text())["binaries"]
    assert binaries == {"nanocodec": "new", "x264": "y"}
    kept = [json.loads(line) for line in (out / "series" / "c8g" / "encodes.jsonl").read_text().splitlines()]
    assert [r.get("id") for r in kept] == [None, "check-start-1|x264-medium|clip|cbr500", "nanocodec-h264@fast|clip|cbr300"]
    assert kept[2]["stream_sha256"] == "s1"


def frame(day, points):
    return {"id": day, "codecs": ["av1"],
            "view": {"values": {f"av1@{p}": {"j": j, "speed": s} for p, (j, s) in points.items()}}}


def test_the_front_comparison_averages_each_front_over_the_shared_speed_range():
    a = frame("d1", {"fast": (-20.0, 100.0), "slow": (-30.0, 10.0)})
    b = frame("d2", {"fast": (-21.0, 100.0), "slow": (-31.0, 10.0), "worse": (-10.0, 50.0)})
    fc = preview_history.front_comparison([a, b])
    c = fc["codecs"]["av1"]
    assert c["speed_range"] == [10.0, 100.0] or all(math.isclose(x, y) for x, y in zip(c["speed_range"], [10.0, 100.0]))
    assert math.isclose(c["j"]["d1"], -25.0) and math.isclose(c["j"]["d2"], -26.0)
    assert fc["mean"]["d2"] < fc["mean"]["d1"]
