"""tools/dev/concurrency_counters.py: the interleaved round plan, the per-clip summary, stream
identity, the event tables, and the refusals that keep a run from being partial (inputs checked
before launch, a worker's error stops the run, concurrency achieved, no verdict on missing
results)."""
import sys
import time
from pathlib import Path
from types import SimpleNamespace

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
                        record("a", "y", 1, "h"), record("b", "y", 1, "k")],
                       ["a", "b"], ["x", "y"])
    assert same == {"x": True, "y": False}
    assert cc.identity_line(same) == "streams: DIFFER on ['y']"


def test_no_identity_verdict_on_missing_results():
    # One clip coded only by one arm, one clip never coded: no verdict, never IDENTICAL.
    same = cc.identity([record("a", "x", 1, "h"), record("b", "x", 1, "h"),
                        record("a", "y", 1, "h")], ["a", "b"], ["x", "y", "z"])
    assert same == {"x": True, "y": None, "z": None}
    assert "NO VERDICT" in cc.identity_line(same)
    assert "NO VERDICT" in cc.identity_line(cc.identity([], ["a", "b"], ["x"]))
    assert "NO VERDICT" in cc.identity_line({})          # nothing at all: never IDENTICAL


def test_report_labels_what_is_measured():
    records = [record("a", "x", 100), record("b", "x", 90, "t")]
    result = {"label": cc.LABEL_LINUX, "machine": "m", "concurrency": 2, "cores": [0, 1],
              "rounds": 1, "codec": "h264", "preset": "medium", "frames": 10,
              "events": ["cycles"], "base": "a", "arms": ["a", "b"],
              "round_log": [{"round": 0, "arm": "a", "encodes": 2, "peak_concurrent": 2},
                            {"round": 0, "arm": "b", "encodes": 2, "peak_concurrent": 1}],
              "identical": cc.identity(records, ["a", "b"], ["x"]),
              "summary": cc.summarise(records, "a", ["cycles"], 10),
              "stdin_arms": ["b"], "load": {"a": {"aggregate_fps": 50.0, "rss_sum_kib": 2048},
                                            "b": {"aggregate_fps": 40.0, "rss_sum_kib": None}}}
    text = cc.format_report(result)
    assert text.startswith("measured: hardware counters")
    assert "streams: DIFFER on ['x']" in text
    assert "cycles=0.000M(-10.00%)" in text
    assert "peak concurrent encodes per round [2, 1] (requested 2): BELOW" in text
    assert "a          aggregate_fps=50.0 rss_sum=2MiB" in text
    assert "b          aggregate_fps=40.0 rss_sum=n/a (stdin input)" in text


def test_load_summary_pools_every_round_per_arm():
    log = [{"arm": "a", "frames": 120, "wall_s": 2.0, "rss_sum_kib": 100},
           {"arm": "a", "frames": 120, "wall_s": 3.0, "rss_sum_kib": 300},
           {"arm": "a", "frames": 120, "wall_s": 4.0, "rss_sum_kib": 200},
           {"arm": "b", "frames": 120, "wall_s": 1.0, "rss_sum_kib": 0}]
    out = cc.load_summary(log)
    assert out["a"] == {"aggregate_fps": 40.0, "rss_sum_kib": 200}     # 360 frames / 9 s
    assert out["b"] == {"aggregate_fps": 120.0, "rss_sum_kib": None}    # none given: n/a


def test_stdin_arm_feeds_the_file_on_stdin_and_reports_peak_rss(tmp_path):
    # The child reads the given file as its stdin; its peak RSS comes back from wait4.
    source = tmp_path / "clip.yuv"
    source.write_bytes(b"x" * 4096)
    out = tmp_path / "copy"
    run = cc.jperf.measure(["/bin/sh", "-c", f"cat > {out}"], 0, {}, stdin=source)
    assert out.read_bytes() == source.read_bytes()
    assert run.max_rss_kib > 0


def test_stdin_arm_must_name_an_arm():
    with pytest.raises(SystemExit):
        cc.main(["--codec", "h264", "--preset", "veryfast", "--arm", "a=/bin/true",
                 "--clips", "quick:x", "--concurrency", "1", "--stdin-arm", "b"])


def test_events_offered_here_only(monkeypatch):
    monkeypatch.setattr(cc, "machine_events", lambda: cc.ZEN3_EVENTS)
    assert list(cc.chosen_events("cycles,l2_dc_miss")) == ["cycles", "l2_dc_miss"]
    with pytest.raises(SystemExit, match="not offered"):
        cc.chosen_events("l3_refill")


def clip(name, source_kbps):
    return SimpleNamespace(name=name, yuv=Path(f"/clips/{name}.yuv"), width=1280, height=720,
                           fps=30.0, frames=300, source_kbps=source_kbps)


def preflight_args(**overrides):
    return SimpleNamespace(**{"frames": 60, "rung": None, "kbps": 1000, "rounds": 1,
                              "concurrency": 2, **overrides})


def test_preflight_refuses_a_clip_over_the_cap(monkeypatch):
    # bodycam_airport at 800 kbps: was dropped inside its worker and the run went on with 3.
    monkeypatch.setattr(cc.frame_cost, "input_problems", lambda arms, clips: [])
    clips = {"ok": clip("ok", 3000.0), "bodycam_airport": clip("bodycam_airport", 1200.0)}
    with pytest.raises(SystemExit, match="bodycam_airport: 1000 kbps is above half"):
        cc.preflight([], clips, preflight_args())
    assert cc.preflight([], {"ok": clips["ok"]}, preflight_args(concurrency=1)) == {"ok": 1000}


def test_preflight_refuses_missing_record_binary_and_clip(tmp_path, monkeypatch):
    # A repo copy without docs/benchmark-fairness.toml: every encode would fail.
    monkeypatch.setattr(cc.frame_cost.fairness, "RECORD", tmp_path / "benchmark-fairness.toml")
    arm = cc.frame_cost.Arm("base", tmp_path / "nanocodec", [])
    with pytest.raises(SystemExit) as stop:
        cc.preflight([arm], {"ok": clip("ok", 3000.0)}, preflight_args(concurrency=1))
    text = str(stop.value)
    assert "refused before launch" in text
    assert "benchmark command record" in text and "not an executable" in text
    assert "no raw file /clips/ok.yuv" in text


def test_preflight_refuses_a_plan_that_never_codes_a_clip(monkeypatch):
    monkeypatch.setattr(cc.frame_cost, "input_problems", lambda arms, clips: [])
    clips = {n: clip(n, 3000.0) for n in "wxyz"}
    assert cc.uncovered_clips(list(clips), 1, 2) == ["y", "z"]
    with pytest.raises(SystemExit, match=r"never code \['y', 'z'\]"):
        cc.preflight([], clips, preflight_args())
    assert cc.uncovered_clips(list(clips), 3, 2) == []


def test_peak_overlap():
    assert cc.peak_overlap([(0, 2), (1, 3), (1.5, 4)]) == 3
    assert cc.peak_overlap([(0, 1), (1, 2), (2, 3)]) == 1      # back to back: one at a time


def jobs(tmp_path, n):
    out = []
    for slot in range(n):
        stream = tmp_path / f"s{slot}.bin"
        stream.write_bytes(b"stream")
        out.append((slot, f"clip{slot}", ["enc"], stream))
    return out


def test_round_runs_every_slot_at_once(tmp_path):
    def measure(slot, argv):
        time.sleep(0.2)
        return {"cycles": slot}
    got, peak, wall = cc.run_round(jobs(tmp_path, 3), measure)
    assert [g["slot"] for g in got] == [0, 1, 2] and peak == 3
    assert 0.2 <= wall < 1.0                 # first start to last end, slots in parallel
    assert all("span" not in g and g["stream_sha256"] for g in got)


def test_worker_error_stops_the_run(tmp_path):
    def measure(slot, argv):
        if slot == 1:
            raise RuntimeError("encode failed")
        return {"cycles": slot}
    with pytest.raises(SystemExit, match=r"slot 1 \(clip1\): RuntimeError: encode failed"):
        cc.run_round(jobs(tmp_path, 3), measure)


def test_short_rounds_are_named():
    log = [{"peak_concurrent": 4}, {"peak_concurrent": 3}]
    assert cc.short_rounds(log, 4) == [log[1]]
