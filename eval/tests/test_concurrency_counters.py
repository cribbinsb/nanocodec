"""tools/dev/concurrency_counters.py: the interleaved round plan, the per-clip summary, stream
identity and the event tables."""
import sys
from pathlib import Path

import pytest

REPO = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO / "tools" / "dev"))
import concurrency_counters as cc  # noqa: E402


def test_rounds_rotate_arms_and_clips():
    plan = cc.plan_rounds(["a", "b"], ["x", "y", "z"], 2, 2)
    assert [(r, arm) for r, arm, _ in plan] == [(0, "a"), (0, "b"), (1, "b"), (1, "a")]
    assert plan[0][2] == [(0, "x"), (1, "y")]
    assert plan[2][2] == [(0, "y"), (1, "z")]       # the clip offset moves each round


def record(arm, clip, cycles, sha="s"):
    return {"arm": arm, "clip": clip, "cycles": cycles, "instructions": None,
            "cpu_s": 1.0, "wall_s": 1.0, "stream_sha256": sha}


def test_summary_is_the_mean_over_clips_of_median_ratios():
    records = [record("a", "x", 100), record("a", "x", 120), record("a", "x", 110),
               record("b", "x", 121), record("a", "y", 200), record("b", "y", 180)]
    out = cc.summarise(records, "a", ["cycles", "instructions"], 10)
    assert out["a"]["cycles"]["per_frame"] == pytest.approx((11 + 20) / 2)
    assert out["b"]["cycles"]["change_pct"] == pytest.approx(100 * ((1.1 + 0.9) / 2 - 1))
    assert out["b"]["instructions"]["per_frame"] is None        # multiplexed: n/a, not 0


def test_identity_per_clip():
    same = cc.identity([record("a", "x", 1, "h"), record("b", "x", 1, "h"),
                        record("a", "y", 1, "h"), record("b", "y", 1, "k")])
    assert same == {"x": True, "y": False}


def test_report_labels_what_is_measured():
    records = [record("a", "x", 100), record("b", "x", 90, "t")]
    result = {"label": cc.LABEL_LINUX, "machine": "m", "concurrency": 2, "cores": [0, 1],
              "rounds": 1, "codec": "h264", "preset": "medium", "frames": 10,
              "events": ["cycles"], "base": "a", "arms": ["a", "b"],
              "identical": cc.identity(records),
              "summary": cc.summarise(records, "a", ["cycles"], 10)}
    text = cc.format_report(result)
    assert text.startswith("measured: hardware counters")
    assert "streams: DIFFER on ['x']" in text
    assert "cycles=0.000M(-10.00%)" in text


def test_events_offered_here_only(monkeypatch):
    monkeypatch.setattr(cc, "machine_events", lambda: cc.ZEN3_EVENTS)
    assert list(cc.chosen_events("cycles,l2_dc_miss")) == ["cycles", "l2_dc_miss"]
    with pytest.raises(SystemExit, match="not offered"):
        cc.chosen_events("l3_refill")
