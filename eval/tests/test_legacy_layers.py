"""Stored own-encoder commands from before exact layer counts (nceval.legacy_layers): a legacy
row codes what it coded on a newer build; a new explicit flat request is honoured on every
path, whatever the binary is called; the reference encoder's own flag is never touched."""
import json
import subprocess
import sys
from pathlib import Path

import pytest

REPO = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO / "eval"))
sys.path.insert(0, str(REPO / "tools" / "bench"))
import box  # noqa: E402
import curvecheck  # noqa: E402
from nceval import fairness, legacy_layers  # noqa: E402

#: main before the change (its encoder read --temporal-layers 1 as the preset's structure).
LEGACY_COMMIT = "c5b698debe6268cebc3cc8b2206adb4ff28ec1d1"


def head_commit() -> str:
    return subprocess.run(["git", "-C", str(REPO), "rev-parse", "HEAD"], capture_output=True,
                          text=True, check=True).stdout.strip()


def own_row(binary: str) -> list[str]:
    return [f"{{BIN}}/{binary}", "encode", "--codec", "h264", "--intra-period", "300",
            "--temporal-layers", "1", "--output", "{OUTPUT}", "--bitrate", "400",
            *(a.replace("{KBPS}", "400") for a in fairness.own_conditions("cbr"))]


def test_the_commit_decides_not_the_binary_name():
    legacy, new = own_row("renamed-candidate"), own_row("nanocodec")
    translated, changed = legacy_layers.current_argv(legacy, LEGACY_COMMIT)
    assert changed and "--temporal-layers" not in translated
    assert translated == [a for i, a in enumerate(legacy) if i not in (6, 7)]
    assert legacy_layers.current_argv(new, head_commit()) == (new, False)


def test_an_unknown_commit_is_refused():
    with pytest.raises(ValueError):
        legacy_layers.current_argv(own_row("nanocodec"), "0" * 40)


@pytest.mark.parametrize("planned_for", [LEGACY_COMMIT, "HEAD"])
def test_curvecheck_runs_a_stored_day_as_it_was_planned(planned_for, tmp_path):
    """A legacy day's row is translated (its stored argv kept beside); a newer day's
    explicit flat row runs as written; the job identity keeps the stored argv."""
    commit = head_commit() if planned_for == "HEAD" else planned_for
    stored = {"id": "nanocodec-h264@medium~2026-12-02|clip|cbr400", "argv": own_row("nanocodec"),
              "family": "nanocodec-h264@medium~2026-12-02", "input": "clip", "kbps": 400,
              "codec": "h264",
              "rung": 400, "history_commit": commit}
    templates = {("nanocodec-h264@medium", curvecheck.KEYED, "clip", 400): (tmp_path, stored)}
    jobs = curvecheck.point_jobs("run", tmp_path, templates,
                                 {("nanocodec-h264@medium", curvecheck.KEYED, "clip"): 400},
                                 {"cand": "0" * 64}, {"cand": None})
    (job,) = jobs
    legacy = planned_for != "HEAD"
    assert ("--temporal-layers" in job["argv"]) != legacy
    assert job["argv"][0] == "{BIN}/nanocodec-cand"
    assert (job.get("argv_recorded") == stored["argv"]) == legacy
    assert job["baseline_id"] == stored["id"]


def test_the_executors_run_a_plan_as_written():
    """box.py and localscreen (which swaps in the source binary, renamed) run the command a
    plan gives: an explicit flat request reaches the encoder."""
    row = {"argv": own_row("renamed-candidate")}
    assert box.concrete(row, {"BIN": "/b", "OUTPUT": "/o"})[6:8] == \
        ["--temporal-layers", "1"]


def test_the_chart_timing_plan_has_no_legacy_own_rows():
    """The chart timers run the checked-in plan's commands as written (aws_timing,
    anchor_chart_timing): its own-encoder rows were migrated (2026-12-05); openh264's
    harness keeps its own flag (the reference control)."""
    record = json.loads((REPO / "docs/results/bd-vs-speed-plan.json").read_text())
    for name, point in record["points"].items():
        argv = point["example"]["argv"]
        pairs = [argv[i:i + 2] for i in range(len(argv) - 1)]
        if name.startswith("nanocodec"):
            assert legacy_layers.LEGACY_FLAG not in pairs, name
        elif name.startswith("openh264"):
            assert legacy_layers.LEGACY_FLAG in pairs, name


def test_staging_refuses_a_history_day_copied_with_the_legacy_flag(tmp_path):
    """2026-12-10: the 12-09 history day reused the 12-04 commands with the binary renamed, so
    the day's encoder coded flat; staging refuses such a job, and accepts the same command for a
    legacy day, without the flag, or as a deliberate flat control."""
    import fleet
    row = own_row("nanocodec-day")
    jobs = {"copied": {"history_commit": head_commit(), "argv": row},
            "legacy day": {"history_commit": LEGACY_COMMIT, "argv": row},
            "dropped": {"history_commit": head_commit(),
                        "argv": legacy_layers.without_legacy_flag(row)},
            "flat control": {"history_commit": head_commit(), "argv": row,
                             "structure": legacy_layers.FLAT_CONTROL}}
    listed = [{"id": name, **job} for name, job in jobs.items()]
    assert legacy_layers.misread_jobs(listed) == ["copied"]
    path = tmp_path / "jobs.json"
    path.write_text(json.dumps(listed))
    with pytest.raises(SystemExit, match="legacy"):
        fleet.stage(tmp_path / "run", path, tmp_path, tmp_path, tmp_path)
    assert not (tmp_path / "run").exists()
