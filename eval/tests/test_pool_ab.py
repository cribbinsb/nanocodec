"""tools/dev/pool_ab.py: the pooled summary, the clip windows and the box's command."""
import json
import math
import os
import sys
from pathlib import Path

import pytest

REPO = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO / "tools" / "dev"))
import pool_ab  # noqa: E402


def test_the_summary_pools_the_clips_with_an_interval():
    lines = [{"dj_pct": v, "dinstr_pct": -v} for v in (1.0, 2.0, 3.0)]
    out = pool_ab.summary(lines)
    assert out["clips"] == 3
    assert out["dj_pct"] == pytest.approx(2.0)
    assert out["dj_low"] < 2.0 < out["dj_high"]
    assert math.isnan(pool_ab.summary([])["dj_pct"])


def test_the_box_command_rebases_the_binaries_and_runs_the_fast_loop_coder():
    run = Path.home() / "nanocodec-data" / "work" / "pool-ab" / "x"
    script = pool_ab.box_script(run, 150)
    assert "R=$HOME/nanocodec-data/work/pool-ab/x" in script
    assert "S=$HOME/nanocodec-data/work/pool-ab/clips-150" in script
    assert "localscreen.py fastloop $R" in script and "--no-count" in script


def test_a_clip_is_coded_at_the_window_or_its_own_length(monkeypatch):
    monkeypatch.setattr(pool_ab.fit_gate, "clip_entries",
                        lambda names: [{"name": "a", "frames_available": 600},
                                 {"name": "b", "frames_available": 147}])
    assert [c["frames_available"] for c in pool_ab.pool_clips(150)] == [150, 147]


def test_only_interpreters_count_as_a_running_screen(tmp_path):
    def process(pid, *args):
        (tmp_path / str(pid)).mkdir()
        (tmp_path / str(pid) / "cmdline").write_bytes(b"\0".join(a.encode() for a in args))

    process(10, "/bin/bash", "-c", "until ! pgrep -f 'nceval.quick --local'; do sleep 5; done")
    assert not pool_ab.local_screen_running(tmp_path)
    process(11, "python3", "-m", "nceval.quick", "--local", "--codec", "av1")
    assert pool_ab.local_screen_running(tmp_path)


def test_landing_callers_score_before_research(tmp_path, monkeypatch):
    monkeypatch.setattr(pool_ab, "QUEUE", tmp_path)
    research = pool_ab.ScorerTurn("research")
    landing = pool_ab.ScorerTurn("landing")
    assert sorted([research.ticket.name, landing.ticket.name])[0] == landing.ticket.name
    with landing:
        assert landing.ticket.exists()
    assert not landing.ticket.exists()


def test_a_shorter_window_rewrites_the_job():
    job = {"frames": 150, "windows": [150], "argv": ["{BIN}/x", "--frames", "150", "--y", "1"]}
    short = pool_ab.window(job, 30)
    assert short["frames"] == 30 and short["windows"] == [30]
    assert short["argv"][short["argv"].index("--frames") + 1] == "30"
    assert pool_ab.window(job, 150) is job


def test_fast_loops_and_pool_screens_do_not_hold_the_scorer(tmp_path):
    def process(pid, *args):
        (tmp_path / str(pid)).mkdir()
        (tmp_path / str(pid) / "cmdline").write_bytes(b"\0".join(a.encode() for a in args))

    process(20, "python3", "-m", "nceval.quick", "--local", "--fast-loop", "--codec", "h264")
    process(21, "python3", "-m", "nceval.quick", "--local", "--chips", "c8i", "--codec", "av1")
    assert not pool_ab.local_screen_running(tmp_path)
    process(22, "/usr/bin/python3", "tools/bench/localscreen.py", "encode", "RUN")
    assert pool_ab.local_screen_running(tmp_path)


def test_a_landing_candidate_waits_a_bounded_time(monkeypatch):
    monkeypatch.setattr(pool_ab, "local_screen_running", lambda: True)
    monkeypatch.setattr(pool_ab, "LANDING_WAIT_S", 0)
    monkeypatch.setattr(pool_ab, "QUIET_POLL_S", 0)
    pool_ab.wait_quiet("landing")  # returns instead of waiting forever


def test_dead_runs_lose_their_streams_and_live_ones_keep_them(tmp_path, monkeypatch):
    monkeypatch.setattr(pool_ab, "ROOT", tmp_path)
    for name, pid in (("dead", 999_999_999), ("live", os.getpid())):
        streams = tmp_path / name / "series" / pool_ab.localscreen.SERIES / "streams"
        streams.mkdir(parents=True)
        (streams / "s.264").write_bytes(b"x")
        (tmp_path / name / "scores.jsonl").write_text("{}\n")
        (tmp_path / name / pool_ab.OWNER).write_text(f"{pid}\n")
    pool_ab.prune_dead_runs()
    assert not (tmp_path / "dead" / "series" / pool_ab.localscreen.SERIES / "streams").exists()
    assert (tmp_path / "dead" / "scores.jsonl").exists()
    assert (tmp_path / "live" / "series" / pool_ab.localscreen.SERIES / "streams").exists()


def test_a_clip_already_staged_is_kept(tmp_path):
    target = tmp_path / "c.yuv.zst"
    target.write_bytes(b"kept")
    pool_ab.copy_frames(tmp_path / "missing.yuv.zst", target, 10)
    assert target.read_bytes() == b"kept"


def test_the_box_job_names_the_clips_its_store_lacks():
    script = pool_ab.box_script(Path.home() / "nanocodec-data" / "x", 150, ["a", "b"])
    assert "for c in a b" in script and pool_ab.MISSING in script


def test_up_to_turns_chunks_score_at_once(tmp_path, monkeypatch):
    monkeypatch.setattr(pool_ab, "QUEUE", tmp_path)
    turns = [pool_ab.ScorerTurn("landing", turns=2) for _ in range(2)]
    for t in turns:
        t.__enter__()  # both admitted at once
    assert all(t.lock for t in turns)
    for t in turns:
        t.__exit__()
    assert not list(tmp_path.glob("0-*"))


def test_the_box_encodes_are_niced_so_other_slots_go_first():
    """2026-12-03: 46 encodes in one slot starved four other jobs on a 48-vCPU box."""
    run = Path.home() / "nanocodec-data" / "x"
    research, landing = pool_ab.box_script(run, 150), pool_ab.box_script(run, 150, [], "landing")
    assert "echo 19 > /proc/self/autogroup" in research  # the box schedules by session
    assert "nice -n 19 python3 tools/bench/localscreen.py" in research
    assert "echo 10 > /proc/self/autogroup" in landing and "nice -n 10 " in landing


def test_a_refused_stream_is_scored_again(tmp_path):
    """2026-12-03: 392 refused VP9 streams stayed "done" and were never scored again."""
    series = tmp_path / "series" / pool_ab.localscreen.SERIES
    series.mkdir(parents=True)
    (series / "scores.jsonl").write_text("".join(json.dumps(r) + "\n" for r in [
        {"id": "a", "refused": "ffmpeg exit 8"}, {"id": "b", "per_frame": {}},
        {"id": "c", "per_frame": {}}, {"id": "c", "refused": "later"},
        {"id": "d", "refused": "first"}, {"id": "d", "per_frame": {}}]))
    assert pool_ab.scored_ids(tmp_path) == {"b", "d"}


def test_the_judge_names_every_clip_without_a_figure_and_gives_no_table(
        tmp_path, monkeypatch, capsys):
    (tmp_path / "jobs.json").write_text(json.dumps(
        [{"family": "base", "input": c, "class": "k"} for c in ("x", "y", "z")]))
    monkeypatch.setattr(pool_ab.devscreen, "load_points", lambda run: None)
    monkeypatch.setattr(pool_ab.devscreen, "clip_quality",
                        lambda points, base, cand: ({"x": 0.01, "y": "no rates"}, None))
    out = pool_ab.judge(tmp_path, [])
    first = capsys.readouterr().out.splitlines()[0]
    assert first.startswith("NO TABLE") and "2 of 3 clips missing: y, z" in first
    assert not out["complete"] and set(out["missing"]) == {"y", "z"}
    pool_ab.judge(tmp_path, [], allow_partial=True)
    assert capsys.readouterr().out.startswith("PARTIAL")


def test_a_dead_processs_ticket_is_removed_when_the_queue_is_read(tmp_path, monkeypatch):
    """2026-12-03: killed runs' tickets stayed and counted as runs waiting."""
    monkeypatch.setattr(pool_ab, "QUEUE", tmp_path)
    alive, dead = os.getpid(), 2 ** 22 + 12345
    (tmp_path / f"0-1.000000-{dead}").touch()
    (tmp_path / f"1-2.000000-{alive}").touch()
    (tmp_path / ".slot0").touch()
    assert pool_ab.live_tickets() == [f"1-2.000000-{alive}"]
    assert not (tmp_path / f"0-1.000000-{dead}").exists() and (tmp_path / ".slot0").exists()


def test_a_killed_run_drops_its_own_tickets(tmp_path, monkeypatch):
    monkeypatch.setattr(pool_ab, "QUEUE", tmp_path)
    turn = pool_ab.ScorerTurn("research", turns=1)
    with turn:
        assert turn.ticket.exists()
        pool_ab.drop_own_tickets()  # what the SIGTERM/SIGHUP handler and atexit do
        assert not turn.ticket.exists()


def test_a_ticket_names_its_owner_by_pid_and_start_time(tmp_path, monkeypatch):
    """A reused PID does not keep a dead ticket; a retitled live owner (a pytest-xdist
    worker) keeps its own (2026-12-03: the command-line check hung the verifier 52 min)."""
    monkeypatch.setattr(pool_ab, "QUEUE", tmp_path)
    me = os.getpid()
    (tmp_path / f"0-1.000000-{me}").write_text(pool_ab.process_start(me))
    (tmp_path / f"0-2.000000-{me}").write_text("1")  # the same PID, started at another time
    assert pool_ab.live_tickets() == [f"0-1.000000-{me}"]
