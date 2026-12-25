"""A stored command's rung keeps its meaning across the ladder's renames (nceval.recorded_rungs),
and both readers that run stored commands with other builds (curvecheck, fastfront) use it."""
import subprocess
import sys
from pathlib import Path

import pytest

REPO = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO / "eval"))
sys.path.insert(0, str(REPO / "tools" / "bench"))
import curvecheck  # noqa: E402
import fastfront  # noqa: E402
from nceval import recorded_rungs  # noqa: E402

#: The history day of 2026-11-20: `slow` was the slowest rung, H.264's old `faster` still there.
OLDEST = "5d33d7e2a"
#: main before AV1's old slowest rung `slower` became `veryslow` (2026-12-24).
BEFORE = "834399b77"
AFTER = subprocess.run(["git", "-C", str(REPO), "rev-parse", "HEAD"], capture_output=True,
                       text=True, check=True).stdout.strip()


def argv(stem, binary="nanocodec-x"):
    return [f"{{BIN}}/{binary}", "encode", "--codec", "av1", "--preset", stem, "--bitrate", "400"]


def test_a_rung_is_asked_for_by_each_builds_own_name():
    run = lambda stem, planned, build: recorded_rungs.current_argv("av1", argv(stem), planned,
                                                                   build)
    assert run("slower", BEFORE, AFTER) == (argv("veryslow"), True)
    assert run("slower", BEFORE, BEFORE) == (argv("slower"), False)
    assert run("veryslow", AFTER, BEFORE) == (argv("slower"), True)
    assert run("slow", OLDEST, AFTER) == (argv("veryslow"), True)
    assert run("fast", BEFORE, AFTER) == (argv("fast"), False)


def test_a_rung_the_build_lacks_is_refused():
    for stem, codec, planned, build in (("slower", "av1", AFTER, BEFORE),  # added since
                                        ("ultrafast", "av1", AFTER, BEFORE),
                                        ("faster", "h264", OLDEST, AFTER)):  # retired since
        with pytest.raises(recorded_rungs.UnknownRung):
            recorded_rungs.current_argv(codec, argv(stem), planned, build)


def test_a_binary_of_unknown_commit_runs_only_rungs_that_kept_their_name():
    assert recorded_rungs.current_argv("av1", argv("fast"), BEFORE, None) == (argv("fast"), False)
    with pytest.raises(recorded_rungs.UnknownRung):
        recorded_rungs.current_argv("av1", argv("slower"), BEFORE, None)


def test_a_family_takes_todays_name():
    name = lambda family, stem, commit: recorded_rungs.today_family(family, argv(stem), commit)
    assert name("nanocodec-av1@slower~2026-12-22~k600", "slower", BEFORE) == \
        "nanocodec-av1@veryslow~2026-12-22~k600"
    assert name("nanocodec-av1@slower~x", "slower", AFTER) == "nanocodec-av1@slower~x"
    assert name("nanocodec-h264@faster~x", "faster", OLDEST) is None
    assert recorded_rungs.today_family("nanocodec-av1@medium~x", ["b", "encode"], OLDEST) == \
        "nanocodec-av1@medium~x"


def stored_job():
    return {"id": "nanocodec-av1@slower~2026-12-22|clip|cbr400", "argv": argv("slower"),
            "family": "nanocodec-av1@slower~2026-12-22", "input": "clip", "codec": "av1",
            "kbps": 400, "rung": 400, "history_commit": BEFORE}


def test_curvecheck_judges_the_old_slowest_rung_against_todays_veryslow(monkeypatch, tmp_path):
    monkeypatch.setattr(curvecheck, "check_conditions", lambda job: None)
    [(run, job)] = curvecheck.under_todays_names([(tmp_path, stored_job(), BEFORE)])
    family = "nanocodec-av1@veryslow"
    assert job["family"] == f"{family}~2026-12-22" and job["argv"] == argv("slower")
    key = (family, curvecheck.KEYED, "clip")
    jobs = lambda commits: curvecheck.point_jobs("run", tmp_path, {(*key, 400): (run, job)},
                                                 {key: 400}, {t: "0" * 64 for t in commits},
                                                 commits)
    cand, main = jobs({"cand": AFTER, "main": BEFORE})
    assert cand["argv"] == argv("veryslow", "nanocodec-cand")
    assert cand["argv_recorded"] == argv("slower")
    assert main["argv"] == argv("slower", "nanocodec-main") and "argv_recorded" not in main
    assert (cand["family"], main["family"]) == (f"{family}~cand", f"{family}~main")
    with pytest.raises(SystemExit):
        jobs({"cand": None})


def test_fastfront_pairs_the_same_rung_of_builds_on_both_sides_of_a_rename(tmp_path, capsys):
    binary = tmp_path / "nanocodec"
    binary.write_bytes(b"x")
    template = {**stored_job(), "base_family": "nanocodec-av1@veryslow", "planned_for": BEFORE,
                "single_key": False, "expected_s": 1.0}
    builds = {c: {"commit": c, "binary": binary} for c in (AFTER, BEFORE)}
    jobs = {j["family"].split("~")[1]: j for j in fastfront.build_jobs([template], builds, "run")}
    assert jobs[AFTER[:12]]["argv"][5] == "veryslow"
    assert jobs[BEFORE[:12]]["argv"][5] == "slower"
    assert {j["family"].split("~")[0] for j in jobs.values()} == {"nanocodec-av1@veryslow"}
    new_rung = {**template, "argv": argv("slower"), "planned_for": AFTER}
    assert fastfront.build_jobs([new_rung], builds, "run") == []
    assert "is not compared" in capsys.readouterr().out
