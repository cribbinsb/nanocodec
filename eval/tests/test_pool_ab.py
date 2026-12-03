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
