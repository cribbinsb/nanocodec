"""The acceptance screen (nceval.quick -> tools/bench/devscreen.py): its plan, its one
verdict, and the retired packed screen's refusals."""
import argparse
import json
import math
import os
import sys
import threading
from pathlib import Path

import pytest

REPO = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO / "tools" / "bench"))
sys.path.insert(0, str(REPO / "eval"))
import box  # noqa: E402
import devpool  # noqa: E402
import devscreen  # noqa: E402
import fleet  # noqa: E402
from nceval import checkrun, devclips, levers, quick  # noqa: E402

BASE, CAND = "nanocodec-av1@faster", "nanocodec-av1@faster~cand"
RUNGS = (300, 500, 800, 1200)


def point(family: str, clip: str, rung: int, quality: float, cpu_s: float,
          frames: int = 150) -> dict:
    """A stored point as report.load_series gives it: rate from its frame bytes, the pooled
    metrics, its encode's CPU time."""
    per_frame_bytes = rung * 1000 // 8 // 30
    pooled = {"psnr_y": quality, "psnr_u": quality + 5, "psnr_v": quality + 5,
              "vmaf_v1": 2 * quality, "ms_ssim": 1 - 1 / quality}
    return {"id": f"{family}|{clip}|cbr{rung}", "family": family, "input": clip, "rung": rung,
            "fps": "30/1", "frames": frames, "windows": [frames], "w": 64, "h": 64,
            "frame_bytes": [per_frame_bytes] * frames, "pooled": pooled, "cpu_s": cpu_s,
            "anchor_extra": False}


def series(clips: list[str], gain_db: float = 0.0, cpu_ratio: float = 1.0) -> dict:
    """{id: point} of base and candidate on `clips`: the candidate `gain_db` better at each
    rung and `cpu_ratio` times the base's CPU."""
    points = {}
    for clip in clips:
        for i, rung in enumerate(RUNGS):
            quality = 30.0 + 3 * i
            for p in (point(BASE, clip, rung, quality, 1.0),
                      point(CAND, clip, rung, quality + gain_db, cpu_ratio)):
                points[p["id"]] = p
    return points


CLIPS = ["a", "b", "c"]


def test_a_screen_without_cpu_on_a_chip_gives_no_verdict():
    """Owner, 2026-11-28: a missing CPU figure is no verdict, never "0 % CPU"."""
    untimed = {pid: {**p, "untimed": True} for pid, p in series(CLIPS, gain_db=0.5).items()}
    result = devscreen.verdict({"c8i": series(CLIPS, gain_db=0.5), "c8g": untimed},
                               BASE, CAND, 0.4, CLIPS)
    assert result["verdict"] == devscreen.NO_VERDICT
    assert set(result["missing"]["c8g"]) == set(CLIPS)
    result = devscreen.verdict({"c8i": series(CLIPS, gain_db=0.5)}, BASE, CAND, 0.4, CLIPS)
    assert result["verdict"] == devscreen.NO_VERDICT and "c8g" in result["missing"]


def test_a_clip_without_quality_gives_no_verdict():
    points = {pid: p for pid, p in series(CLIPS, gain_db=0.5).items()
              if not (p["input"] == "b" and p["family"] == CAND and p["rung"] != 300)}
    result = devscreen.verdict({"c8i": points, "c8g": points}, BASE, CAND, 0.4, CLIPS)
    assert result["verdict"] == devscreen.NO_VERDICT and "b" in result["missing"]["c8i"]


#: vc1k_android_indoor_slowmotion_darklight, H.264 veryfast (2026-12-02): the BASE's MS-SSIM
#: and PSNR do not rise with rate (300 -> 1200 kbps) while its VMAF does; the candidate matches.
FLAT_MS_SSIM = (0.98546, 0.98526, 0.98526, 0.98539)


def flat_base(points: dict, clip: str) -> dict:
    """`points` with both arms' MS-SSIM and PSNR flat on `clip` (the base's curves refused)."""
    out = {}
    for pid, p in points.items():
        if p["input"] == clip:
            i = RUNGS.index(p["rung"])
            pooled = {**p["pooled"], "ms_ssim": FLAT_MS_SSIM[i] + (0.0001 if CAND in pid else 0),
                      "psnr_y": 38.0, "psnr_u": 43.0, "psnr_v": 43.0}
            p = {**p, "pooled": pooled}
        out[pid] = p
    return out


def test_a_clip_the_base_curve_refuses_leaves_the_view_without_voiding_the_screen():
    """V14 as the benchmark's report has it: the base is the anchor, so a clip whose BASE curve
    breaks the rules is out of view for both arms, recorded, and the screen judges the rest."""
    clips = [f"c{i:02d}" for i in range(12)]
    points = flat_base(series(clips, gain_db=0.5), "c03")
    result = devscreen.verdict({"c8i": points, "c8g": points}, BASE, CAND, 0.4, clips)
    assert result["verdict"] == devscreen.FAST_BETTER and not result["missing"]
    assert all(chip["clips"] == 11 and "c03" not in chip["per_clip"]
               for chip in result["chips"].values())
    view = result["out_of_view"]
    assert (view["clips"], view["planned"]) == (1, 12)
    assert view["clip_metrics"] == {"psnr_yuv": 1, "ms_ssim": 1}
    assert set(next(iter(view["why"]["c03"].values()))) == {"psnr_yuv", "ms_ssim"}
    assert "out of view" in devscreen.describe({**result, "codec": "h264", "preset": "veryfast",
                                                "params": [], "base_params": []})
    json.dumps(result)  # recorded in the result JSON as it stands


def test_too_much_of_the_draw_out_of_view_gives_no_verdict_with_the_reason():
    points = flat_base(series(CLIPS, gain_db=0.5), "b")
    result = devscreen.verdict({"c8i": points, "c8g": points}, BASE, CAND, 0.4, CLIPS)
    assert result["verdict"] == devscreen.NO_VERDICT
    assert "1 of 3 clips out of view" in result["missing"][devscreen.DRAW]["out of view"]
    assert set(result["chips"]) == {"c8i", "c8g"}  # the figures still shown beside it


def test_a_candidate_curve_the_rules_refuse_is_still_missing():
    """Only the base's (the anchor's) curve takes a clip out of view; the candidate's own
    refusal is a finding about the candidate."""
    points = {pid: p for pid, p in series(CLIPS, gain_db=0.5).items()}
    for pid, p in points.items():
        if p["input"] == "b" and p["family"] == CAND:
            points[pid] = {**p, "pooled": {**p["pooled"], "ms_ssim": 0.9}}
    result = devscreen.verdict({"c8i": points, "c8g": points}, BASE, CAND, 0.4, CLIPS)
    assert result["verdict"] == devscreen.NO_VERDICT and "b" in result["missing"]["c8i"]
    assert result["out_of_view"]["clips"] == 0


def shifted(points: dict, clip: str, gain_db: float) -> dict:
    """`points` with the candidate's quality on `clip` raised by `gain_db` on every metric."""
    out = {}
    for pid, p in points.items():
        if p["input"] == clip and p["family"] == CAND:
            q = p["pooled"]["psnr_y"] + gain_db
            p = {**p, "pooled": point(CAND, clip, p["rung"], q, p["cpu_s"])["pooled"]}
        out[pid] = p
    return out


@pytest.mark.parametrize("gain_db, kind, label, verdict", [
    (20.0, devscreen.CANDIDATE_ABOVE, "CANDIDATE BETTER EVERYWHERE", devscreen.FAST_BETTER),
    (-20.0, devscreen.CANDIDATE_BELOW, "CANDIDATE WORSE EVERYWHERE", devscreen.NO_VERDICT)])
def test_curves_that_do_not_overlap_leave_the_view_with_their_direction(gain_db, kind, label,
                                                                       verdict):
    """vc1k_android_indoor_slowmotion_darklight, H.264 veryfast (2026-12-02): the candidate's
    MS-SSIM lay wholly above the base's, so BD had no common range and the whole screen gave NO
    VERDICT. As the report's V14 (the family loses the clip, which leaves the common set), the
    clip leaves the view for both arms, never extrapolated, recorded with its direction."""
    clips = [f"c{i:02d}" for i in range(12)]
    points = shifted(series(clips, gain_db=0.5), "c03", gain_db)
    result = devscreen.verdict({"c8i": points, "c8g": points}, BASE, CAND, 0.4, clips)
    assert result["verdict"] == verdict
    assert all(chip["clips"] == 11 for chip in result["chips"].values())
    view = result["out_of_view"]
    assert view["kinds"] == {"c03": kind} and view["by_kind"] == {kind: 1}
    assert set(next(iter(view["why"]["c03"].values()))) == set(devscreen.bdj.METRICS)
    assert kind in view["reason"]
    text = devscreen.describe({**result, "codec": "h264", "preset": "veryfast", "params": [],
                               "base_params": []})
    assert f"DROPPED c03: {label}" in text and "kbps against the base's" in text
    json.dumps(result)


def test_a_dropped_loser_never_lets_the_candidate_through():
    """Coordinator, 2026-12-02: a clip dropped with the candidate below the base would raise
    its mean, so it is NO VERDICT with a LOOK, however small a share of the draw; a clip
    dropped with the candidate above is not (it can only lower the mean)."""
    clips = [f"c{i:02d}" for i in range(20)]
    worse = devscreen.verdict({"pc": shifted(series(clips, gain_db=0.5), "c07", -20.0)},
                              BASE, CAND, 0.4, clips, ("pc",))
    assert worse["verdict"] == devscreen.NO_VERDICT
    assert worse["missing"] == {devscreen.DRAW: {
        "c07": "candidate worse everywhere on c07: look"}}
    assert worse["look"] == [{"clip": "c07", "reason": "candidate worse everywhere on c07: look"}]
    text = devscreen.describe({**worse, "codec": "h264", "preset": "veryfast", "params": [],
                               "base_params": []})
    assert "LOOK: candidate worse everywhere on c07: look" in text
    better = devscreen.verdict({"pc": shifted(series(clips, gain_db=0.5), "c07", 20.0)},
                               BASE, CAND, 0.4, clips, ("pc",))
    assert better["verdict"] == devscreen.FAST_BETTER and not better["look"]


def test_a_mixed_drop_is_a_loser_too():
    """Metrics that disagree on the direction (one wholly below) give NO VERDICT as well."""
    clips = [f"c{i:02d}" for i in range(20)]
    points = {}
    for pid, p in shifted(series(clips, gain_db=0.5), "c07", 20.0).items():
        if p["input"] == "c07" and p["family"] == CAND:  # VMAF wholly below, the rest above
            p = {**p, "pooled": {**p["pooled"], "vmaf_v1": p["pooled"]["vmaf_v1"] - 80}}
        points[pid] = p
    result = devscreen.verdict({"pc": points}, BASE, CAND, 0.4, clips, ("pc",))
    assert result["out_of_view"]["kinds"] == {"c07": devscreen.MIXED}
    assert result["verdict"] == devscreen.NO_VERDICT and result["look"]


def test_non_overlap_counts_against_the_out_of_view_limit():
    points = shifted(series(CLIPS, gain_db=0.5), "b", 20.0)
    result = devscreen.verdict({"c8i": points, "c8g": points}, BASE, CAND, 0.4, CLIPS)
    assert result["verdict"] == devscreen.NO_VERDICT
    assert "1 of 3 clips out of view" in result["missing"][devscreen.DRAW]["out of view"]


def test_a_short_curve_that_does_not_overlap_is_still_missing():
    """Only whole curves leave the view: a candidate missing a rung is a failed encode or
    score, missing and retried, whichever way its remaining points lie."""
    points = {pid: p for pid, p in shifted(series(CLIPS, gain_db=0.5), "b", 20.0).items()
              if not (p["input"] == "b" and p["family"] == CAND and p["rung"] == 300)}
    result = devscreen.verdict({"c8i": points, "c8g": points}, BASE, CAND, 0.4, CLIPS)
    assert result["verdict"] == devscreen.NO_VERDICT and "b" in result["missing"]["c8i"]
    assert result["out_of_view"]["clips"] == 0


def test_the_verdict_charges_k_times_the_cpu_of_the_same_encodes():
    better = series(CLIPS, gain_db=0.5, cpu_ratio=1.01)
    result = devscreen.verdict({"c8i": better, "c8g": better}, BASE, CAND, 0.4, CLIPS)
    chip = result["chips"]["c8i"]
    assert chip["dj_pct"] < 0 and math.isclose(chip["dcpu_pct"], 1.0, rel_tol=1e-9)
    assert math.isclose(chip["score"], chip["dj_pct"] + 0.4 * chip["dcpu_pct"])
    assert result["verdict"] == devscreen.FAST_BETTER  # the fast loop ranks, never adopts
    dearer = series(CLIPS, gain_db=0.5, cpu_ratio=1.5)
    result = devscreen.verdict({"c8i": better, "c8g": dearer}, BASE, CAND, 0.4, CLIPS)
    assert result["verdict"] == devscreen.FAST_WORSE  # it must rank better on both chips


def test_the_verdict_names_are_shared():
    assert (quick.IMPROVES, quick.DOES_NOT, quick.NO_VERDICT) == \
        (devscreen.IMPROVES, devscreen.DOES_NOT, devscreen.NO_VERDICT)


def test_each_clip_is_one_unit_of_interleaved_pairs():
    clips = [{"name": "x", "width": 1280, "height": 720, "fps": 30.0, "source_kbps": 9000,
              "content_class": "crowd", "frames_available": 600}]
    jobs = devscreen.screen_jobs("av1", "faster", ["a.b=1"], ["c.d=2"], clips)
    assert len(jobs) == 2 * len(RUNGS) and {j["unit"] for j in jobs} == {"x"}
    order = [j["family"] for j in sorted(jobs, key=lambda j: j["unit_order"])]
    assert order == [BASE, CAND, CAND, BASE, BASE, CAND, CAND, BASE]  # A B, B A, ...
    for job in jobs:
        assert "c.d=2" in job["argv"]  # the base parameter on both sides
        assert ("a.b=1" in job["argv"]) == (job["family"] == CAND)
        assert job["frames"] == 600 and job["windows"] == [150, 600] and job["keyint"] == 150
    queue = fleet.WorkQueue(jobs)
    unit = queue.take("box", set())
    assert [j["id"] for j in unit] == [j["id"] for j in sorted(jobs, key=lambda j: j["unit_order"])]
    assert queue.take("box", set()) is None


def test_the_fast_loops_fixed_half_is_unsealed_diverse_and_explained():
    entries = devclips.fixed_list()
    assert all(e["why"] for e in entries) and len({e["name"] for e in entries}) == len(entries)
    assert len(entries) >= 2 * (devclips.LOOP_CLIPS // 2)


def test_the_fast_loop_records_each_clips_half_and_scores_each_half():
    loop = {"choice": "loop sample", "seed": "2026-12-03",
            "halves": {"a": devclips.FIXED, "b": devclips.RANDOM, "c": devclips.RANDOM}}
    chip = {"per_clip": {"a": {"dj_pct": 1.0, "dcpu_pct": 0.0},
                         "b": {"dj_pct": -1.0, "dcpu_pct": -2.0},
                         "c": {"dj_pct": -3.0, "dcpu_pct": 0.0}}}
    got = devscreen.loop_result(loop, {"chips": {"pc": chip}}, 0.5)
    assert got["halves"][devclips.FIXED]["pc"] == {"clips": 1, "score": pytest.approx(1.0)}
    # the mean of log ratios, as the overall score (dJ -2.005 %, dCPU -1.005 %)
    assert got["halves"][devclips.RANDOM]["pc"] == {"clips": 2,
                                                    "score": pytest.approx(-2.508, abs=1e-3)}
    assert got["clip_halves"] == loop["halves"] and "evidence" not in got
    named = devscreen.loop_result({"choice": "diagnostic", "evidence": False,
                                   "halves": {"a": "named"}}, {"chips": {}}, 0.5)
    assert named["evidence"] is False


def test_the_retired_packed_screen_options_are_refused():
    for option in ("--cpu-plan", "--cpu-summary", "--binary", "--rotation", "--workers"):
        with pytest.raises(SystemExit, match="retired"):
            quick.refuse_retired(["--codec", "av1", f"{option}=x"])
    quick.refuse_retired(["--codec", "av1", "--param", "a=1"])
    with pytest.raises(SystemExit, match="default"):  # local is the default (2026-12-10)
        quick.refuse_retired(["--codec", "av1", "--local"])


def test_overlay_names_check_against_their_registered_parameter():
    # light.* (light superblocks) is an overlay like nonbase.* and key.*: tuned fast-rung
    # points set it, and stage 1 refused them as unknown until 2026-11-23
    assert checkrun.base_name("light.planner.lambda_scale") == "planner.lambda_scale"
    assert checkrun.base_name("nonbase.vp9.shave_gap") == "vp9.shave_gap"
    assert checkrun.base_name("key.h264.trellis_i8x8") == "h264.trellis_i8x8"
    assert checkrun.base_name("quant.trellis") == "quant.trellis"


def screen_args(**kw):
    return argparse.Namespace(**{"arm": [], "plan": None, "param": [], "preset": None,
                                 "base_param": [], "base_commit": None, **kw})


def test_arms_come_from_arm_plan_and_param_each_on_the_base(tmp_path):
    plan = tmp_path / "arms.json"
    plan.write_text(json.dumps([{"preset": "fast", "params": ["x=1"], "base_params": ["y=2"]}]))
    arms = devscreen.arms_of(screen_args(arm=["faster:a=1,b=2"], plan=str(plan),
                                         param=["c=3"], preset="medium", base_param=["s=9"]))
    assert arms == [devscreen.Arm("faster", ("a=1", "b=2"), ("s=9",)),
                    devscreen.Arm("fast", ("x=1",), ("s=9", "y=2")),
                    devscreen.Arm("medium", ("c=3",), ("s=9",))]
    with pytest.raises(SystemExit):
        devscreen.arms_of(screen_args())
    with pytest.raises(SystemExit):
        devscreen.arms_of(screen_args(arm=["faster"]))


def test_both_param_reaches_both_sides_and_arm_params_the_candidate_only():
    p = argparse.ArgumentParser()
    devscreen.add_screen_arguments(p)
    a = p.parse_args(["--codec", "h264", "--base-commit", "old", "--arm",
                      "fast:layers.count=2,layers.adaptive=0", "--both-param", "x=1",
                      "--base-param", "y=2"])  # --base-param: the old spelling, same list
    assert a.base_param == ["x=1", "y=2"]
    [arm] = devscreen.arms_of(a)
    assert arm.sides("new", "old") == {
        "base": {"commit": "old", "params": ["x=1", "y=2"]},
        "cand": {"commit": "new", "params": ["x=1", "y=2", "layers.count=2",
                                             "layers.adaptive=0"]}}
    header = devscreen.sides_header([devscreen.Arm("fast", ("layers.count=2",))], "new", "old")
    assert header[0] == "fast: base old: <none>; cand new: layers.count=2"
    assert "candidate only" in header[1] and "--both-param" in header[1]
    assert devscreen.sides_header([devscreen.Arm("fast", ("a=1",))], "new", None) == []
    forced = devscreen.Arm("fast", (), ("layers.count=2",))
    assert devscreen.sides_header([forced], "new", "old") == [
        "fast: base old: layers.count=2; cand new: layers.count=2"]


def test_a_chips_jobs_name_their_screen_and_build(tmp_path):
    binary = tmp_path / "nanocodec"
    binary.write_bytes(b"build")
    jobs = [{"id": f"{BASE}|x|cbr300", "argv": ["{BIN}/nanocodec", "encode"], "input": "x"}]
    [job] = devscreen.chip_jobs(jobs, "s1", "abcdef1234567890", binary)
    assert job["id"] == f"s1/{BASE}|x|cbr300" and job["id"].split("|")[1] == "x"
    assert job["argv"] == ["{BIN}/nanocodec-abcdef123456", "encode"]
    assert job["binary_source"] == str(binary) and job["binary_sha256"] == fleet.sha256(binary)


def test_a_code_change_arm_needs_no_parameters_and_runs_the_base_build(tmp_path):
    arms = devscreen.arms_of(screen_args(arm=["fast:"], preset="medium", base_commit="p"))
    assert arms == [devscreen.Arm("fast", ()), devscreen.Arm("medium", ())]
    with pytest.raises(SystemExit):
        devscreen.arms_of(screen_args(arm=["fast:"]))
    after, before = tmp_path / "after", tmp_path / "before"
    after.write_bytes(b"after")
    before.write_bytes(b"before")
    jobs = [{"id": f"{BASE}|x|cbr300", "family": BASE, "argv": ["{BIN}/nanocodec", "encode"]},
            {"id": f"{BASE}~cand|x|cbr300", "family": BASE + devscreen.CAND_SUFFIX,
             "argv": ["{BIN}/nanocodec", "encode"]}]
    base, cand = devscreen.chip_jobs(jobs, "s1", "aaaaaaaaaaaaaaaa", after,
                                     ("bbbbbbbbbbbbbbbb", before))
    assert base["argv"][0] == "{BIN}/nanocodec-bbbbbbbbbbbb"
    assert base["binary_sha256"] == fleet.sha256(before)
    assert cand["argv"][0] == "{BIN}/nanocodec-aaaaaaaaaaaa"
    assert cand["binary_sha256"] == fleet.sha256(after)
    assert quick.code_change({"commit": "a" * 16, "base_commit": "b" * 16}) == \
        "code bbbbbbbbbbbb..aaaaaaaaaaaa"
    assert quick.code_change({"commit": "a" * 16}) is None


def test_a_box_checks_a_jobs_own_build_once(tmp_path):
    (tmp_path / "nanocodec-abc").write_bytes(b"build")
    (tmp_path / "nanocodec-xyz").write_bytes(b"other")
    job = {"argv": ["{BIN}/nanocodec-abc"],
           "binary_sha256": fleet.sha256(tmp_path / "nanocodec-abc")}
    state = {"bin": tmp_path, "hashes": {}}
    assert box.job_binary(job, state) == job["binary_sha256"]
    assert state["hashes"] == {"nanocodec-abc": job["binary_sha256"]}  # checked once
    with pytest.raises(box.Refusal, match="V2"):
        box.job_binary({"argv": ["{BIN}/nanocodec-xyz"], "binary_sha256": "0" * 64}, state)


def test_the_queue_takes_later_screens_and_says_when_it_is_idle():
    queue = fleet.WorkQueue([])
    assert queue.idle()
    queue.add([{"id": "s/a", "unit": "u1", "unit_order": 0, "input": "c"}])
    queue.add([{"id": "s/a", "unit": "u1", "unit_order": 0, "input": "c"}])  # once only
    assert queue.total == 1 and not queue.idle()
    unit = queue.take("box", set())
    assert [j["id"] for j in unit] == ["s/a"] and not queue.idle()
    queue.settle("box", {"s/a"})
    assert queue.idle()


class FakePool:
    def __init__(self):
        self.queue, self.stop = fleet.WorkQueue([]), threading.Event()
        self.started = "1"  # this driver's stamp (box names box<slot>-<started>-<generation>)


def test_the_pool_routes_a_finished_request_and_stops_when_idle(tmp_path, monkeypatch):
    monkeypatch.setattr(devpool, "POOL", tmp_path / "pool")
    home = devpool.pool_dir("c8i")
    run = tmp_path / "runs" / "s1-c8i"
    (run / "series" / "c8i").mkdir(parents=True)
    jobs = [{"id": "s1/f|x|cbr300", "unit": "x", "input": "x"}]
    devpool.submit("c8i", run, jobs)
    boxdir = home / "series" / "c8i" / "box0-1-0"
    (boxdir / "streams").mkdir(parents=True)
    (boxdir / "streams" / "s.ivf").write_bytes(b"stream")
    records = [{"box": {"layout": "queue"}}, {"id": "reference|r|0", "reference": True,
                                              "stream_sha256": "r"},
               {"id": "s1/f|x|cbr300", "stream_sha256": "h", "stream": "streams/s.ivf"},
               {"id": "s2/f|x|cbr300", "stream_sha256": "h2", "stream": "streams/t.ivf"}]
    (boxdir / "encodes.jsonl").write_text("".join(json.dumps(r) + "\n" for r in records))
    pool = FakePool()
    driver = devpool.Driver("c8i", pool, idle_minutes=1)
    driver.step(0.0)
    assert pool.queue.total == 1 and not devpool.done(run, "c8i")
    pool.queue.take("box0-1-0", set())
    pool.queue.settle("box0-1-0", {"s1/f|x|cbr300"})
    driver.step(1.0)
    assert devpool.done(run, "c8i") and not driver.open
    merged = [json.loads(line) for line in
              (run / "series" / "c8i" / "encodes.jsonl").read_text().splitlines()]
    assert [r.get("id") for r in merged] == [None, "reference|r|0", "s1/f|x|cbr300"]
    assert (run / "series" / "c8i" / "streams" / "s.ivf").read_bytes() == b"stream"
    assert not devpool.unrouted(home)
    driver.step(30.0)
    assert not pool.stop.is_set()
    driver.step(62.0)  # idle for over a minute: the pool stops
    assert pool.stop.is_set()


def test_a_pool_box_holds_two_units_and_is_never_ended_by_an_empty_queue():
    import datetime
    import types
    jobs = [{"id": f"s/{u}{i}", "unit": u, "unit_order": i, "input": u}
            for u in "abcd" for i in range(2)]
    queue = fleet.WorkQueue(jobs)
    pool = types.SimpleNamespace(a=types.SimpleNamespace(lifetime=180), queue=queue,
                                 persistent=True, inbox_units=devpool.INBOX_UNITS,
                                 wanted=lambda index: True)
    session = types.SimpleNamespace(launched=datetime.datetime.now(datetime.timezone.utc))
    feed = fleet.BoxFeed(pool, session, "box0", "a")
    written = []
    feed.ensure_clip = lambda job: None
    feed.write = lambda path, text: written.append(path)
    feed.top_up(recorded=set())
    assert len(written) == devpool.INBOX_UNITS  # the rest stays for the pool's other boxes
    feed.top_up(recorded={j["id"] for j in queue.held("box0")})
    feed.top_up(recorded={j["id"] for j in queue.held("box0")})
    assert queue.pending_count() == 0 and not any(p.endswith("END") for p in written)


def test_a_pool_box_over_the_target_takes_nothing_more_and_ends():
    import datetime
    import types
    queue = fleet.WorkQueue([{"id": "s/a0", "unit": "a", "unit_order": 0, "input": "a"}])
    pool = types.SimpleNamespace(a=types.SimpleNamespace(lifetime=180), queue=queue,
                                 persistent=True, inbox_units=devpool.INBOX_UNITS,
                                 wanted=lambda index: index < 3)
    session = types.SimpleNamespace(launched=datetime.datetime.now(datetime.timezone.utc))
    feed = fleet.BoxFeed(pool, session, "box3-1-0", "a")
    written = []
    feed.write = lambda path, text: written.append(path)
    feed.top_up(recorded=set())
    assert written == ["bench/inbox/END"] and queue.pending_count() == 1


def test_an_arm_is_one_costed_ledger_row_with_both_chips():
    from nceval import levers
    chip = lambda cpu: {"clips": 12, "dj_pct": -0.5, "dj_low": -0.9, "dj_high": -0.1,
                        "dcpu_pct": cpu, "score_low": -1, "score_high": 0}
    result = {"arms": [{"codec": "av1", "preset": "fast", "params": ["a.b=1"],
                        "base_params": [], "k": 0.2, "verdict": quick.IMPROVES, "commit": "c" * 40,
                        "chips": {"c8i": chip(1.0), "c8g": chip(2.0)},
                        "draw": {"seed": "2026-11-29", "families": [], "clips": []},
                        "decision": {"flags": [{"clip": "x", "dj_pct": 9.0}]}},
                       {"codec": "av1", "preset": "fast", "params": ["a.b=2"],
                        "base_params": [], "k": 0.2, "verdict": quick.NO_VERDICT,
                        "commit": "c" * 40, "chips": {}}]}
    [row] = quick.ledger_rows(result, "test")
    assert (row["x86_pct"], row["jetson_pct"], row["j"], row["lo"]) == (1.0, 2.0, -0.5, -0.9)
    assert levers.costed(row) and row["level"] == quick.LEVEL
    assert row["draw"] == "adoption:2026-11-29" and row["guards"] == ["look: x dJ +9.0 %"]


def test_one_arm_whose_judgement_raises_leaves_the_others_judged(monkeypatch, capsys):
    def judge(a, arm, commit, runs, builds, pool):
        if arm.preset == "slow":
            raise FileNotFoundError("encodes.jsonl")
        return {"verdict": devscreen.IMPROVES, "preset": arm.preset}
    monkeypatch.setattr(devscreen, "judge", judge)
    a = argparse.Namespace(codec="vp9", base_commit_canonical=None)
    arms = [(devscreen.Arm("fast", ("a.b=1",)), {}), (devscreen.Arm("slow", ("a.b=1",)), {})]
    results = devscreen.judge_all(a, arms, "c0ffee", {}, {})
    assert [r["verdict"] for r in results] == [devscreen.IMPROVES, devscreen.NO_VERDICT]
    assert "encodes.jsonl" in results[1]["missing"]["all"]


def test_a_run_gives_back_its_arm_for_resume(tmp_path):
    arm = devscreen.Arm("fast", ("x.y=2",), ("e.f=3",))
    with pytest.raises(SystemExit, match="not resumable"):
        devscreen.read_arm(tmp_path)
    loop = {"choice": "loop sample", "seed": "2026-12-03", "halves": {"c1": "fixed"}}
    devscreen.write_arm(tmp_path, "vp9", arm, "d59c940fbd67aa", None, loop=loop)
    got = devscreen.read_arm(tmp_path)
    assert got["commit"] == "d59c940fbd67aa" and got["params"] == ["x.y=2"]
    assert got["base_params"] == ["e.f=3"] and got["loop"] == loop


def test_a_resumed_screen_adopts_its_request(tmp_path, monkeypatch):
    monkeypatch.setattr(devpool, "POOL", tmp_path / "pool")
    run = tmp_path / "runs" / "r1-c8i"
    (run / "series" / "c8i").mkdir(parents=True)
    path = devpool.submit("c8i", run, [{"id": "r1/j"}])
    path.write_text(json.dumps({**json.loads(path.read_text()), "pid": 0}))  # its screen ended
    assert devpool.adopt("c8i", run)
    request = json.loads(path.read_text())
    assert request["pid"] == os.getpid() and request["jobs"] == [{"id": "r1/j"}]
    (devpool.series_dir(run, "c8i") / devpool.DONE_MARK).write_text("{}")
    assert not devpool.adopt("c8i", run)  # routed: nothing to adopt


def test_routing_takes_one_copy_per_job_whose_stream_is_still_here(tmp_path, monkeypatch):
    monkeypatch.setattr(devpool, "POOL", tmp_path / "pool")
    home = devpool.pool_dir("c8i")
    run = tmp_path / "runs" / "s1-c8i"
    (run / "series" / "c8i").mkdir(parents=True)
    job = "s1/f|x|cbr300"
    request = {"run": str(run), "jobs": [{"id": job}]}

    def box(name: str, stream: bool) -> None:
        boxdir = home / "series" / "c8i" / name
        (boxdir / "streams").mkdir(parents=True)
        if stream:
            (boxdir / "streams" / "s.ivf").write_bytes(name.encode())
        records = [{"box": {"layout": "queue"}},
                   {"id": job, "stream_sha256": "h", "stream": "streams/s.ivf"}]
        (boxdir / "encodes.jsonl").write_text("".join(json.dumps(r) + "\n" for r in records))
    box("box0-215413-0", stream=False)  # an earlier driver's end removed its stream
    box("box1-221230-0", stream=True)   # coded again by the next driver
    box("box0-235340-0", stream=True)   # and once more by the latest
    devpool.route(home, "c8i", request, {job}, {})
    merged = [json.loads(line) for line in
              (run / "series" / "c8i" / "encodes.jsonl").read_text().splitlines()]
    assert [r.get("id") for r in merged].count(job) == 1
    assert (run / "series" / "c8i" / "streams" / "s.ivf").read_bytes() == b"box0-235340-0"


def test_a_request_whose_routing_raises_leaves_the_router_running(tmp_path, monkeypatch,
                                                                    capsys):
    monkeypatch.setattr(devpool, "POOL", tmp_path / "pool")
    run = tmp_path / "runs" / "s1-c8i"
    (run / "series" / "c8i").mkdir(parents=True)
    devpool.submit("c8i", run, [{"id": "s1/f|x|cbr300", "unit": "x", "input": "x"}])
    pool = FakePool()
    driver = devpool.Driver("c8i", pool, idle_minutes=1)
    driver.step(0.0)
    pool.queue.take("box0-1-0", set())
    pool.queue.settle("box0-1-0", {"s1/f|x|cbr300"})

    def broken(*_args):
        raise FileNotFoundError("a removed stream")
    monkeypatch.setattr(devpool, "route", broken)
    driver.step(1.0)
    driver.step(2.0)  # logged once, not tried again at once
    assert capsys.readouterr().out.count("routing failed") == 1
    assert driver.open and not devpool.done(run, "c8i")
    monkeypatch.setattr(devpool, "route", lambda *args: None)
    driver.step(1.0 + devpool.ROUTE_RETRY_S)  # retried once the wait is over
    assert not driver.open and not driver.unroutable


def test_a_screen_waits_through_pool_restarts_by_others(tmp_path, monkeypatch):
    run = tmp_path / "r1-c8i"
    (run / "series" / "c8i").mkdir(parents=True)
    # the pool goes down and comes back three times (deliberate restarts), then routes the run
    states = iter([False, True, False, True, False, True, True])
    ensured = []
    monkeypatch.setattr(devpool, "running", lambda series: next(states))
    monkeypatch.setattr(devpool, "ensure", lambda series, **pool: ensured.append(series))
    calls = {"n": 0}

    def done(run_, series):
        calls["n"] += 1
        if calls["n"] == 7:
            (devpool.series_dir(run_, series) / devpool.DONE_MARK).write_text(
                json.dumps({"quarantined": {}}))
        return calls["n"] > 7
    monkeypatch.setattr(devpool, "done", done)
    monkeypatch.setattr(devscreen, "POLL_S", 0)
    assert devscreen.wait_routed(run, "c8i", {}) is None
    assert len(ensured) == 3


def test_each_arm_is_recorded_as_soon_as_it_is_judged(monkeypatch):
    recorded = []
    monkeypatch.setattr(devscreen.levers, "record", lambda rows, what: recorded.append(rows))
    chip = {"clips": 12, "dj_pct": -0.5, "dj_low": -0.9, "dj_high": -0.1, "dcpu_pct": 1.0}

    def judge(a, arm, commit, runs, builds, pool):
        if arm.preset == "slow":
            assert len(recorded) == 1  # the first arm's row is in before the next is judged
        return {"verdict": devscreen.IMPROVES, "codec": "vp9", "preset": arm.preset,
                "params": list(arm.params), "base_params": [], "k": 0.2, "commit": commit,
                "chips": {"c8i": chip, "c8g": chip}}
    monkeypatch.setattr(devscreen, "judge", judge)
    a = argparse.Namespace(codec="vp9", base_commit_canonical=None, record=True,
                           json=Path("out.json"))
    arms = [(devscreen.Arm("fast", ("a.b=1",)), {})]
    devscreen.judge_all(a, arms, "c0ffee", {}, {})
    devscreen.judge_all(a, [(devscreen.Arm("slow", ("a.b=1",)), {})], "c0ffee", {}, {})
    assert [rows[0]["base"] for rows in recorded] == ["fast", "slow"]


def test_the_local_screen_decides_on_its_one_series():
    """Owner, 2026-12-01: a local screen is the same verdict with one series, `pc`."""
    better = series(CLIPS, gain_db=0.5, cpu_ratio=1.01)
    result = devscreen.verdict({"pc": better}, BASE, CAND, 0.4, CLIPS, ("pc",))
    assert set(result["chips"]) == {"pc"} and result["verdict"] == devscreen.FAST_BETTER
    assert devscreen.verdict({}, BASE, CAND, 0.4, CLIPS, ("pc",))["verdict"] == \
        devscreen.NO_VERDICT


def local_run(tmp_path, base_ir: int, cand_ir: int, base_s: float, cand_s: float,
              cand_sha: str = "s") -> tuple[Path, dict]:
    import localscreen
    jobs = []
    for clip in ("c1", "c2"):
        for rung in (300, 500, 800):
            for family in (BASE, CAND):
                jobs.append({"id": f"{family}|{clip}|cbr{rung}", "family": family,
                             "input": clip, "rung": rung, "frames": 150, "windows": [150]})
    run = tmp_path / "run-pc"
    (run / "series" / "pc").mkdir(parents=True)
    (run / "jobs.json").write_text(json.dumps(jobs))
    counts, points = [], {}
    for base, cand in localscreen.subset_pairs(jobs, 2):
        assert base["rung"] == cand["rung"] == 500  # the middle rung, base and candidate
        counts += [{"id": base["id"], "instructions": base_ir, "stream_sha256": "s"},
                   {"id": cand["id"], "instructions": cand_ir, "stream_sha256": "s"}]
        points[base["id"]] = {"cpu_s": base_s, "stream_sha256": "s"}
        points[cand["id"]] = {"cpu_s": cand_s, "stream_sha256": cand_sha}
    (run / "series" / "pc" / localscreen.INSTRUCTIONS).write_text(
        "".join(json.dumps(c) + "\n" for c in counts))
    return run, points


def test_the_local_cpu_check_needs_time_and_instructions_to_agree(tmp_path):
    """2026-12-01: VVC AMVR counted +3.1 % in callgrind but timed +6.7 % on both chips."""
    import localscreen
    run, points = local_run(tmp_path, 1000, 1031, 1.0, 1.067)
    check = localscreen.cpu_check([run], points, 2)
    assert check["pairs"] == 2 and not check["agrees"]
    run, points = local_run(tmp_path / "b", 1000, 1031, 1.0, 1.04)
    assert localscreen.cpu_check([run], points, 2)["agrees"]
    run, points = local_run(tmp_path / "c", 1000, 1031, 1.0, 1.04, cand_sha="other")
    assert not localscreen.cpu_check([run], points, 2)["agrees"]  # not the timed streams


def test_a_disagreeing_local_check_sends_the_change_to_the_paid_screen(tmp_path):
    run, points = local_run(tmp_path, 1000, 1031, 1.0, 1.067)
    judged = {"verdict": devscreen.IMPROVES}
    devscreen.local_check(judged, [run], {"pc": points})
    assert judged["verdict"] == devscreen.localscreen.PAID_REQUIRED


def test_a_local_arm_is_one_ledger_row_with_the_pcs_cpu():
    chip = {"clips": 60, "dj_pct": -0.5, "dj_low": -0.9, "dj_high": -0.1, "dcpu_pct": 1.0,
            "score_low": -1, "score_high": 0}
    result = {"arms": [{"codec": "vvc", "preset": "fast", "params": ["a.b=1"],
                        "base_params": [], "k": 0.2, "verdict": quick.IMPROVES, "commit": "c" * 40,
                        "chips": {"pc": chip}, "local_cpu": {"reason": "agree"},
                        "draw": {"seed": "2026-12-01", "families": [], "clips": []},
                        "decision": {"flags": []}}]}
    [row] = quick.ledger_rows(result, "test")
    assert row["level"] == quick.LOCAL_LEVEL and row["x86_pct"] == 1.0
    assert "instruction check: agree" in row["x86_how"] and row["jetson_pct"] is None
    assert "local screen" in row["jetson_how"]


def test_local_clips_are_shared_leased_and_swept(tmp_path, monkeypatch):
    """2026-12-01: staged clips of killed screens filled the agents' RAM /tmp. One shared copy
    on disk, leased; the last holder removes it; what no live process holds is swept."""
    import localscreen
    monkeypatch.setattr(localscreen, "CLIPS", tmp_path / "clips")
    monkeypatch.setattr(localscreen, "SCRATCH", tmp_path / "scratch")
    monkeypatch.setattr(localscreen, "decompress", lambda source, target: target.write_bytes(b"y"))
    monkeypatch.setattr(localscreen.diskguard, "check_disk", lambda work: None)
    first, second = localscreen.Leases(), localscreen.Leases()
    raw = first.take("c1", Path("c1.yuv.zst"))
    assert second.take("c1", Path("c1.yuv.zst")) == raw and raw.exists()
    first.release("c1")
    assert raw.exists()  # the second still holds it
    second.release("c1")
    assert not raw.exists() and (tmp_path / "clips" / "c1.lock").exists()  # a stable lock
    held = localscreen.Leases()
    kept = held.take("c2", Path("c2.yuv.zst"))
    orphan = localscreen.Leases().take("c3", Path("c3.yuv.zst"))  # its holder "died"
    import gc
    gc.collect()
    dead = tmp_path / "scratch" / "999999999-encode-x"
    dead.mkdir(parents=True)
    localscreen.sweep()
    assert kept.exists() and not orphan.exists() and not dead.exists()
    held.release("c2")
    assert not kept.exists()


def test_one_clip_at_two_windows_is_two_shared_clips(tmp_path, monkeypatch):
    """2026-12-09: the store was keyed by clip name, so a 150-frame and a 600-frame run of one
    clip took each other's file and box.py refused it (V9). Each window has its own file, of
    exactly its frames, and a name-only file left by older code is swept like any other."""
    import subprocess
    import localscreen
    monkeypatch.setattr(localscreen, "CLIPS", tmp_path / "clips")
    monkeypatch.setattr(localscreen, "SCRATCH", tmp_path / "scratch")
    monkeypatch.setattr(localscreen.diskguard, "check_disk", lambda work: None)
    w, h = 4, 2
    frame = w * h * 3 // 2
    uses = []
    for frames in (150, 600):
        run = tmp_path / f"run{frames}"
        (run / "stage" / "clips").mkdir(parents=True)
        subprocess.run(["zstd", "-q", "-o", str(run / "stage" / "clips" / "c1.yuv.zst")],
                       input=bytes(i % 251 for i in range(frame * frames)), check=True)
        job = {"input": "c1", "w": w, "h": h, "frames": frames}
        use = localscreen.ClipUse(run, [job], tmp_path / f"links{frames}")
        use.take(job)
        uses.append((use, job, tmp_path / f"links{frames}" / "c1.yuv"))
    (short, short_job, short_link), (long_, long_job, long_link) = uses
    assert short_link.resolve() != long_link.resolve()
    assert short_link.stat().st_size == frame * 150 and long_link.stat().st_size == frame * 600
    short.done(short_job)
    assert not short_link.exists() and long_link.stat().st_size == frame * 600
    long_.done(long_job)
    assert not long_link.exists()


def test_a_clip_taken_while_it_is_being_removed_stays(tmp_path, monkeypatch):
    """2026-12-09 (review): the remover unlinked the lock's name, a taker locked a fresh lock
    file and found the clip, and the remover then deleted it. A taker that arrives while the
    sweep holds the key's lock exclusively waits for it, then has a clip it can read through
    another sweep."""
    import threading
    import localscreen
    monkeypatch.setattr(localscreen, "CLIPS", tmp_path / "clips")
    monkeypatch.setattr(localscreen, "SCRATCH", tmp_path / "scratch")
    monkeypatch.setattr(localscreen, "decompress", lambda source, target: target.write_bytes(b"y"))
    monkeypatch.setattr(localscreen.diskguard, "check_disk", lambda work: None)
    localscreen.Leases().take("c1", Path("c1.yuv.zst"))  # its holder "died": unheld
    import gc
    gc.collect()
    reader, got = localscreen.Leases(), {}
    taker = threading.Thread(target=lambda: got.update(path=reader.take("c1", Path("c1.yuv.zst"))))
    real = Path.unlink

    def unlink(path, *args, **kwargs):  # just after the sweep's first removal, the taker arrives
        real(path, *args, **kwargs)
        if not taker.is_alive() and not got:
            taker.start()
            taker.join(0.3)
            assert taker.is_alive()  # waiting for the lock, not handed the clip being removed
    monkeypatch.setattr(Path, "unlink", unlink)
    localscreen.sweep()
    monkeypatch.setattr(Path, "unlink", real)
    taker.join()
    localscreen.sweep()  # held: kept
    assert got["path"].read_bytes() == b"y"
    reader.release("c1")
    assert not got["path"].exists()


def test_a_local_encode_timed_out_twice_counts_for_quality_only(tmp_path):
    """2026-12-01: a local record marked untimed without the report's `untimed_reason` crashed
    the AV2 slower arm's judgement (KeyError). Such a point is loaded with its reason, and
    left out of the CPU ratio."""
    import report
    run = tmp_path / "run-pc"
    base = run / "series" / "pc"
    base.mkdir(parents=True)
    job = {"id": "j1", "family": BASE, "input": "c", "rung": 300, "frames": 150,
           "windows": [150]}
    (run / "jobs.json").write_text(json.dumps([job]))
    record = {"id": "j1", "family": BASE, "stream_sha256": "s", "stream": "streams/j1",
              "cpu_s": 1.0, "untimed": True}
    for extra in ({"timing_refused": "V7: wall over CPU"}, {"untimed_reason": "V7: twice"}):
        (base / "encodes.jsonl").write_text(json.dumps({**record, **extra}) + "\n")
        (base / "scores.jsonl").write_text(json.dumps(
            {"id": "j1", "series": "pc", "stream_sha256": "s", "pooled": {}}) + "\n")
        points = report.load_series(run, {"j1": job}, check_speed=False)["pc"]
        assert points["j1"]["untimed"]
    assert "c" not in devscreen.clip_cpu(points, BASE, CAND)  # no time to pair


def fast_loop_run(tmp_path) -> tuple[Path, list[dict]]:
    """An instruction fast loop's run: two clips, one of them long-window."""
    jobs = []
    for clip, frames in (("c1", 150), ("c2", 600)):
        for rung in RUNGS:
            for family in (BASE, CAND):
                jobs.append({"id": f"{family}|{clip}|cbr{rung}", "family": family,
                             "input": clip, "rung": rung, "frames": frames, "w": 64, "h": 64,
                             "windows": sorted({150, frames})})
    run = tmp_path / "run-pc"
    (run / "series" / "pc").mkdir(parents=True)
    (run / "jobs.json").write_text(json.dumps(jobs))
    devscreen.write_arm(run, "av1", devscreen.Arm("faster", ("a.b=1",), ()), "c" * 40, None,
                        cpu=devscreen.CPU_INSTRUCTIONS)
    return run, jobs


def test_the_fast_loop_ranks_on_every_encodes_instructions_without_timing(tmp_path):
    """Owner, 2026-12-02: fast loops queued 30+ min on the two timing cores. By default the
    fast loop's CPU is each clip's instructions over its ladder, counted on every encode (no
    time at all, so the points are untimed), labelled so nobody reads it as an adoption."""
    run, jobs = fast_loop_run(tmp_path)
    assert devscreen.by_instructions(run)
    points = {pid: {**p, "untimed": True, "cpu_s": 99.0} for pid, p in
              series(["c1", "c2"], gain_db=0.5).items()}
    for job in jobs:  # the candidate 1 % more instructions at every rung
        points[job["id"]]["instructions"] = 1010 if job["family"] == CAND else 1000
    terms = devscreen.instruction_terms({"pc": run}, {"pc": points})
    assert terms["pc"]["c1"] == pytest.approx(math.log(1.01))
    result = devscreen.verdict({"pc": points}, BASE, CAND, 0.4, ["c1", "c2"], ("pc",), terms)
    assert result["verdict"] == devscreen.FAST_BETTER_INSTR
    assert result["chips"]["pc"]["dcpu_pct"] == pytest.approx(1.0)
    assert "CPU = instructions" in result["verdict"] and "ranking only" in result["verdict"]
    assert "CPU = instructions (perf" in devscreen.describe(
        {**result, "codec": "av1", "preset": "faster", "params": ["a.b=1"], "base_params": []})
    arm = {**result, "codec": "av1", "preset": "faster", "params": ["a.b=1"], "base_params": [],
           "commit": "c" * 40}
    [row] = quick.ledger_rows({"arms": [arm]}, "test")
    assert row["level"] == quick.INSTRUCTION_FAST_LOOP_LEVEL and row["x86_pct"] == \
        pytest.approx(1.0)
    assert "CPU = instructions" in row["x86_how"]
    # one encode without its count leaves that clip without CPU: no verdict
    del points[jobs[0]["id"]]["instructions"]
    terms = devscreen.instruction_terms({"pc": run}, {"pc": points})
    assert isinstance(terms["pc"]["c1"], str) and isinstance(terms["pc"]["c2"], float)
    assert devscreen.verdict({"pc": points}, BASE, CAND, 0.4, ["c1", "c2"], ("pc",),
                             terms)["verdict"] == devscreen.NO_VERDICT


def test_the_fast_loops_count_comes_from_perf_or_the_encode_is_refused(tmp_path):
    import localscreen
    out = tmp_path / "perf.csv"
    command = localscreen.perf_command(out)
    assert command[5:7] == ["perf", "stat"] and "instructions:u" in command
    assert command[-1] == "--" and "LD_LIBRARY_PATH" in command
    out.write_text("# started\n\n11514488816,,instructions:u,970491366,100.00,,\n")
    assert localscreen.read_perf(out) == 11514488816
    out.write_text("<not counted>,,instructions:u,0,0.00,,\n")
    with pytest.raises(localscreen.box.JobFailure):
        localscreen.read_perf(out)


def test_the_instruction_fast_loop_is_the_default_and_never_uses_the_timing_cores(monkeypatch):
    import localscreen
    p = argparse.ArgumentParser()
    devscreen.add_screen_arguments(p)
    parse = lambda *extra: p.parse_args(["--codec", "av1", *extra])  # noqa: E731
    assert devscreen.instruction_fast_loop(parse("--fast-loop"))
    assert devscreen.instruction_fast_loop(parse("--fast-loop", "--paid"))
    assert not devscreen.instruction_fast_loop(parse("--fast-loop", "--timed-fast-loop"))
    assert not devscreen.instruction_fast_loop(parse())  # adoption: unchanged
    with pytest.raises(SystemExit):
        devscreen.instruction_fast_loop(parse("--timed-fast-loop"))
    monkeypatch.setattr(localscreen, "away_from_timing", lambda: set(range(32)))
    cpus = localscreen.fast_loop_cpus(localscreen.FAST_LOOP_WORKERS)
    assert len(cpus) == 8 and not set(cpus) & {14, 15, 30, 31}
    monkeypatch.setattr(localscreen, "away_from_timing", lambda: {14, 15, 30, 31, 3})
    assert localscreen.fast_loop_cpus(20) == [3]
    assert "host-timed" not in " ".join(localscreen.fastloop_command(Path("r"), 8))


def test_the_local_screens_instruction_check_counts_with_perf_not_callgrind(tmp_path,
                                                                             monkeypatch):
    """Owner, 2026-12-02: callgrind's ~40x slowdown put 23 processes on the PC. The matched
    subset's counts come from native encodes under the CPU's instruction counter."""
    import localscreen
    seen = []

    def run(command, cwd, **_kw):
        seen.append(command)
        out = Path(command[command.index("-o") + 1])
        out.write_text("1234,,instructions:u,1,100.00,,\n")
        (cwd / "stream.ivf").write_bytes(b"s")
        return argparse.Namespace(returncode=0, stderr="")
    monkeypatch.setattr(localscreen.subprocess, "run", run)
    monkeypatch.setattr(localscreen, "strip", lambda stream, codec: 0)
    job = {"id": "j", "codec": "av1", "binary_source": "/bin/nanocodec",
           "argv": ["{BIN}/nanocodec-x", "encode", "--input", "{INPUT}", "--output", "{OUTPUT}"]}
    rec = localscreen.count_instructions(job, tmp_path / "c.yuv", tmp_path / "w")
    assert rec["instructions"] == 1234 and rec["stream_sha256"]
    assert "perf" in seen[0] and not any("valgrind" in a or "callgrind" in a for a in seen[0])


def test_each_half_is_aggregated_as_the_overall_score_is():
    """2026-12-03 review: -20 % and +24 % in dJ, CPU unchanged: overall -0.40 %, and the half
    report said +2.00 % for the same two clips (arithmetic mean of percentages)."""
    import math
    quality = {"a": math.log(0.8), "b": math.log(1.24)}
    cpu = {"a": 0.0, "b": 0.0}
    overall = devscreen.chip_score(quality, cpu, ["a", "b"], 0.5)
    assert overall["score"] == pytest.approx(-0.40, abs=0.005)
    loop = {"choice": "loop sample", "seed": "s", "halves": {"a": devclips.FIXED,
                                                             "b": devclips.FIXED}}
    got = devscreen.loop_result(loop, {"chips": {"pc": overall}}, 0.5)
    assert got["halves"][devclips.FIXED]["pc"]["score"] == pytest.approx(overall["score"])


def test_distinct_fast_loops_get_distinct_ledger_rows(tmp_path, monkeypatch):
    """2026-12-03 review: an 8- and a 16-clip loop on one seed shared a row id, and every
    named diagnostic run was `diagnostic`; the second was dropped silently."""
    def arm(loop):
        return {"codec": "av1", "preset": "medium", "params": ["a.b=1"], "base_params": [],
                "verdict": devscreen.FAST_BETTER_INSTR, "k": 0.4, "commit": "c" * 40,
                "cpu_measure": devscreen.CPU_INSTRUCTIONS, "loop": loop, "missing": {},
                "chips": {"pc": {"score": -0.2, "dj_pct": -0.3, "dcpu_pct": 0.25, "clips": 8,
                                 "dj_low": -0.5, "dj_high": -0.1}}}
    clips = lambda n: [{"name": f"c{i}", "frames_available": 150} for i in range(n)]
    loops = [devscreen.loop_record({"choice": "loop sample", "seed": "2026-12-03"}, clips(8)),
             devscreen.loop_record({"choice": "loop sample", "seed": "2026-12-03"}, clips(16)),
             devscreen.loop_record({"choice": "diagnostic", "evidence": False}, clips(2)),
             devscreen.loop_record({"choice": "diagnostic", "evidence": False},
                                   [{"name": "x", "frames_available": 150}])]
    rows = [quick.ledger_rows({"arms": [arm(loop)]}, "t")[0] for loop in loops]
    assert len({r["id"] for r in rows}) == 4
    assert rows[0]["draw"].startswith("fast-loop:2026-12-03:n8:")
    assert rows[2]["draw"].startswith("diagnostic:n2:")
    path = tmp_path / "levers.jsonl"
    assert levers.append(rows[:1], path) == 1
    assert levers.append(rows[:1], path) == 0  # the same measurement again: kept once
    with pytest.raises(levers.LedgerCollision, match=rows[0]["id"]):
        levers.append([{**rows[0], "j": 1.5}, rows[1]], path)  # a different one: never silent
    assert levers.append(rows[1:2], path) == 0  # the rows beside it were written


def test_chips_choose_the_pools_a_screen_runs_on():
    """--chips c8i: the x86 pool alone (owner, 2026-12-03: eight c8i.2xlarge boxes)."""
    p = argparse.ArgumentParser()
    devscreen.add_screen_arguments(p)
    both = p.parse_args(["--codec", "av1", "--paid"])
    devscreen.choose_series(both)
    assert both.chips == ("c8i", "c8g")
    a = p.parse_args(["--codec", "av1", "--chips", "c8i", "--pool-boxes", "8"])
    assert a.chips == ("c8i",) and a.pool_boxes == 8
    assert p.parse_args(["--codec", "av1", "--chips", "c8g,c8i"]).chips == ("c8i", "c8g")
    for bad in ("pc", "c8i,zen5", ""):
        with pytest.raises(SystemExit):
            p.parse_args(["--codec", "av1", "--chips", bad])
    assert devscreen.series_for(False, ("c8i",)) == {"c8i": devscreen.SERIES["c8i"]}
    assert devscreen.series_for(False) == devscreen.SERIES
    assert devscreen.series_for(True, ("c8i",)) == devscreen.LOCAL_SERIES


def test_a_c8i_screen_submits_one_run_to_the_x86_pool(tmp_path, monkeypatch):
    submitted, staged = [], []
    monkeypatch.setattr(devscreen, "make_run", lambda name, series, jobs: tmp_path / series)
    monkeypatch.setattr(devscreen, "write_arm", lambda *args, **kw: None)
    monkeypatch.setattr(devscreen, "chip_jobs", lambda jobs, *rest: jobs)
    monkeypatch.setattr(devpool, "stage", lambda series, *rest: staged.append(series))
    monkeypatch.setattr(devpool, "submit", lambda series, *rest: submitted.append(series))
    a = argparse.Namespace(local=False, chips=("c8i",), dry_run=False, base_builds=None,
                           base_commit_canonical=None, codec="av1")
    runs = devscreen.submit_arm(a, devscreen.Arm("medium", ("a.b=1",)), "c" * 40, "n", [],
                                {"x86_64": Path("x"), "aarch64": Path("y")}, None, [])
    assert list(runs) == ["c8i"] and submitted == staged == ["c8i"]


def test_a_c8i_screen_is_one_costed_row_saying_why_arm_was_not_timed():
    chip = {"clips": 64, "dj_pct": -0.5, "dj_low": -0.9, "dj_high": -0.1, "dcpu_pct": 1.0,
            "score_low": -1, "score_high": 0}
    result = {"arms": [{"codec": "av1", "preset": "fast", "params": ["a.b=1"],
                        "base_params": [], "k": 0.2, "verdict": quick.IMPROVES, "commit": "c" * 40,
                        "chips": {"c8i": chip},
                        "draw": {"seed": "2026-12-03", "families": [], "clips": []}}]}
    [row] = quick.ledger_rows(result, "test")
    assert row["x86_pct"] == 1.0 and row["jetson_how"] == quick.C8I_ONLY_ARM_HOW
    assert levers.costed(row) and row["level"] == quick.LEVEL


def test_the_screen_is_local_unless_paid():
    """Owner, 2026-12-01: non-SIMD changes adopt on the free local screen; until 2026-12-10 the
    paid chips were the default and a launcher without --local paid for them."""
    p = argparse.ArgumentParser()
    devscreen.add_screen_arguments(p)
    parse = lambda *extra: p.parse_args(["--codec", "av1", *extra])  # noqa: E731
    local = parse()
    devscreen.choose_series(local)
    assert local.local and devscreen.series_for(local.local, local.chips) == devscreen.LOCAL_SERIES
    paid = parse("--paid", "--chips", "c8i")
    devscreen.choose_series(paid)
    assert not paid.local and list(devscreen.series_for(paid.local, paid.chips)) == ["c8i"]
    with pytest.raises(SystemExit, match="--paid"):
        devscreen.choose_series(parse("--chips", "c8i"))
