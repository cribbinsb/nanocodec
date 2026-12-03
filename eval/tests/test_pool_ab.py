"""tools/dev/pool_ab.py: the pooled summary, the clip windows and the box's command."""
import math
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
