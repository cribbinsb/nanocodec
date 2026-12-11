"""The long-window fast loop (tools/bench/longwindow.py, devscreen --fast-loop --long-window):
its clips, its plan at both key shares, its one judged window, its key report and ledger rows."""
import argparse
import json
import sys
from pathlib import Path

import pytest

REPO = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO / "tools" / "bench"))
sys.path.insert(0, str(REPO / "eval"))
import devscreen  # noqa: E402
import longwindow  # noqa: E402
from nceval import key_shares, quick  # noqa: E402

BASE, CAND = "nanocodec-av1@medium", "nanocodec-av1@medium~cand"
RUNGS = (300, 500, 800, 1200)


def test_each_source_is_one_raw_clip_per_share_window(monkeypatch):
    """box.py V9: a raw clip holds exactly the frames a job codes, so 600 and 900 are two."""
    assert [s.period for s in longwindow.SHARES] == list(key_shares.KEY_SHARES) == [150, 300]
    assert [s.window for s in longwindow.SHARES] == [600, 900]
    source = {"name": "src", "family": "f", "frames_available": 900}
    clips = longwindow.all_share_clips([source])
    assert [(c["name"], c["source"], c["frames_available"]) for c in clips] == [
        ("src-w600", "src", 600), ("src-w900", "src", 900)]
    monkeypatch.setattr(devscreen.devsets, "admitted", lambda which=None: frozenset({"src"}))
    devscreen.devclips.check_unsealed(clips)  # a window of a dev clip is that dev clip


def test_each_arm_is_planned_once_per_share_at_its_window_and_key_period():
    source = {"name": "x", "width": 1280, "height": 720, "fps": 30.0, "source_kbps": 9000,
              "content_class": "crowd", "family": "f", "frames_available": 900}
    clips = longwindow.all_share_clips([source])
    for share in longwindow.SHARES:
        arm = devscreen.Arm("medium", ("a.b=1",), (), share.period)
        assert arm.window == share.window
        mine = arm.clips(clips)
        assert [c["name"] for c in mine] == [f"x-w{share.window}"]
        jobs = devscreen.screen_jobs("av1", "medium", ["a.b=1"], [], mine, arm.key_period)
        assert len(jobs) == 2 * len(RUNGS)
        for job in jobs:
            assert job["frames"] == share.window and job["keyint"] == share.period
            assert job["windows"] == [150, share.window]
            assert job["argv"][job["argv"].index("--intra-period") + 1] == str(share.period)
    plain = devscreen.Arm("medium", ("a.b=1",))
    assert plain.window is None and plain.clips(clips) == clips
    assert devscreen.run_name("av1", devscreen.Arm("medium", (), (), 300), "c").endswith("-k300")


def test_the_long_window_is_a_fast_loop_option_only(monkeypatch):
    source = {"name": "src", "family": "f", "content_class": "static", "width": 1280,
              "height": 720, "frames_available": 600, "half": "fixed"}
    asked = {}

    def sample(n, seed, made, min_frames):
        asked.update(n=n, min_frames=min_frames)
        return [source]
    monkeypatch.setattr(devscreen.devclips, "loop_sample", sample)
    monkeypatch.setattr(devscreen, "prepared_frames", lambda: {})
    p = argparse.ArgumentParser()
    devscreen.add_screen_arguments(p)
    a = p.parse_args(["--codec", "av1", "--long-window"])
    with pytest.raises(SystemExit, match="fast loop"):
        devscreen.screen_clips(a)
    a = p.parse_args(["--codec", "av1", "--long-window", "--fast-loop"])
    clips, stage = devscreen.screen_clips(a)
    assert stage is None and {c["frames_available"] for c in clips} == {600, 900}
    assert asked == {"n": longwindow.LOOP_CLIPS, "min_frames": longwindow.LONGEST}
    assert set(a.loop["halves"].values()) == {"fixed"} and len(a.loop["halves"]) == 2


def window_point(family: str, clip: str, rung: int, short_q: float, long_q: float,
                 frames: int = 600) -> dict:
    """A long-window point: its 150-frame prefix scores `short_q`, the whole window `long_q`."""
    def pooled(q):
        return {"psnr_y": q, "psnr_u": q + 5, "psnr_v": q + 5, "vmaf_v1": 2 * q,
                "ms_ssim": 1 - 1 / q}
    return {"id": f"{family}|{clip}|cbr{rung}", "family": family, "input": clip, "rung": rung,
            "fps": "30/1", "frames": frames, "windows": [150, frames], "w": 64, "h": 64,
            "frame_bytes": [rung * 1000 // 8 // 30] * frames, "pooled": pooled(long_q),
            "window_pooled": {150: pooled(short_q)}, "cpu_s": 1.0, "anchor_extra": False}


def test_a_long_window_arm_is_judged_on_its_window_alone():
    """The candidate loses on the 150-frame prefix and gains on the long window: the long-window
    judgement sees only the gain, the usual one the mean of both."""
    points = {}
    for i, rung in enumerate(RUNGS):
        q = 30.0 + 3 * i
        for p in (window_point(BASE, "c", rung, q, q), window_point(CAND, "c", rung, q - 1, q + 1)):
            points[p["id"]] = p
    long_only = devscreen.clip_quality(points, BASE, CAND, 600)[0]["c"]
    both = devscreen.clip_quality(points, BASE, CAND)[0]["c"]
    assert long_only < 0 and long_only < both


def scored(tmp_path, period: int = 150, frames: int = 600) -> Path:
    """A run with one clip at two rungs, scored: the candidate's first key 10 % larger and
    0.5 dB better, its periodic keys 20 % smaller and 0.3 dB worse."""
    run = tmp_path / "run-pc"
    (run / "series" / "pc").mkdir(parents=True)
    jobs, records = [], []
    for rung in (300, 800):
        for family in (BASE, CAND):
            jid = f"s/{family}|c-w{frames}|cbr{rung}"
            jobs.append({"id": jid, "family": family, "input": f"c-w{frames}", "rung": rung,
                         "kbps": rung, "frames": frames, "windows": [150, frames]})
            cand = family == CAND
            sizes, psnr = [1000] * frames, [35.0] * frames
            sizes[0], psnr[0] = (11000, 40.5) if cand else (10000, 40.0)
            for i in range(period, frames, period):
                sizes[i], psnr[i] = (4000, 37.7) if cand else (5000, 38.0)
            records.append({"id": jid, "frame_bytes": sizes,
                            "per_frame": {"psnr_y": psnr, "psnr_u": psnr, "psnr_v": psnr,
                                          "vmaf_v1": [90.0] * frames,
                                          "ms_ssim": [0.99] * frames}})
    (run / "jobs.json").write_text(json.dumps(jobs))
    (run / "series" / "pc" / "scores.jsonl").write_text(
        "".join(json.dumps(r) + "\n" for r in records))
    return run


def test_the_key_report_comes_from_the_points_stored_scores(tmp_path):
    run = scored(tmp_path)
    r = longwindow.key_report(run, "pc", BASE, CAND, 150)
    assert r["pairs"] == 2 and "1/150" in r["label"] and "600-frame" in r["label"]
    # first key 10000 B of a 1 s buffer of 300 kbps (37500 B) and of 800 kbps (100000 B)
    assert r["first_key_buffer_share"]["base"] == pytest.approx((10000 / 37500 + 0.1) / 2)
    assert r["first_key_dpsnr_yuv"] == pytest.approx(0.5)
    assert r["periodic_key_bytes_ratio"] == pytest.approx(0.8)
    assert r["periodic_key_dpsnr_yuv"] == pytest.approx(-0.3)
    assert r["periodic_key_dvmaf_v1"] == pytest.approx(0.0)
    text = longwindow.describe_key_report(r)
    assert "descriptive only" in text and "x0.800" in text and "+0.50 dB" in text
    assert longwindow.key_report(run, "pc", BASE, "other", 150)["pairs"] == 0


def share_result(period: int, score: float) -> dict:
    return {"preset": "medium", "params": ["a.b=1"], "base_params": [], "key_period": period,
            "verdict": devscreen.FAST_BETTER_INSTR if score < 0 else devscreen.FAST_WORSE_INSTR,
            "chips": {"pc": {"score": score}}, "missing": {}}


def test_a_change_ranks_better_only_when_it_wins_at_both_shares():
    [row] = longwindow.shares_summary([share_result(150, -0.4), share_result(300, -0.2)])
    assert row["ranking"].startswith("LONG WINDOW BETTER") and row["mean_score"] == \
        pytest.approx(-0.3)
    [row] = longwindow.shares_summary([share_result(150, -0.9), share_result(300, 0.1)])
    assert row["ranking"].startswith("LONG WINDOW NOT BETTER")
    [row] = longwindow.shares_summary([share_result(150, -0.9)])
    assert row["ranking"].startswith("NO VERDICT") and row["mean_score"] is None
    assert "1/150 -0.90" in longwindow.describe_summary(row)
    assert longwindow.shares_summary([{**share_result(150, -1), "key_period": None}]) == []


def test_a_long_window_arm_is_one_ledger_row_per_share():
    arm = {**share_result(300, -0.2), "codec": "av1", "k": 0.4, "commit": "c" * 40,
           "cpu_measure": devscreen.CPU_INSTRUCTIONS,
           "chips": {"pc": {"score": -0.2, "dj_pct": -0.3, "dcpu_pct": 0.25, "clips": 12,
                            "dj_low": -0.5, "dj_high": -0.1}}}
    [row] = quick.ledger_rows({"arms": [arm]}, "test")
    assert row["level"] == quick.INSTRUCTION_FAST_LOOP_LEVEL + quick.LONG_WINDOW_SUFFIX
    loop = devscreen.loop_record({"seed": "2026-12-03"}, [{"name": "c-w900",
                                                           "frames_available": 900}])
    [row] = quick.ledger_rows({"arms": [{**arm, "loop": loop}]}, "test")
    assert row["draw"] == loop["draw"] + ":1/300"
    assert row["draw"].startswith("fast-loop:2026-12-03:n1:")
