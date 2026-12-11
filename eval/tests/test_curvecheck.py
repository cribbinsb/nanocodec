"""tools/bench/curvecheck.py: the distance to a stored curve, the frozen plan, the verdicts
and their exit statuses, the draw, and the binding of scores to the run's own builds."""
import argparse
import json
import math
import sys
from pathlib import Path

import pytest

REPO = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO / "tools" / "bench"))
import curvecheck  # noqa: E402

PLANES = ("psnr_y", "psnr_u", "psnr_v")
FAM, KEY = "nanocodec-h264@fast", curvecheck.KEYED
HISTORY = curvecheck.BENCH / "bp4-fasthist-2026-12-03-c8i"


def point(kbps, db, rung=500):
    """A point whose three metrics rise together: PSNR (all planes) `db`, VMAF 2 db, MS-SSIM
    db / 2 in dB."""
    pooled = {**{p: db for p in PLANES}, "vmaf_v1": 2 * db,
              "ms_ssim": 1 - 10 ** (-(db / 2) / 10)}
    return {"kbps_coded": kbps, "pooled": pooled, "rung": rung, "family": "f", "id": f"{kbps}"}


LADDER = (300, 500, 800, 1200)
CURVE = [point(r, db, r) for r, db in zip(LADDER, (30.0, 32.0, 34.0, 36.0))]


def manifest(clips, windows=(150,), rung=500):
    return {"picks": {(FAM, KEY): {c: rung for c in clips}},
            "ladders": {(FAM, KEY, c): list(LADDER) for c in clips},
            "windows": {(FAM, KEY, c): list(windows) for c in clips}}


def base_views(clips, windows=(150,)):
    return {(FAM, KEY, c, w): CURVE for c in clips for w in windows}


# --- the distance ---------------------------------------------------------------------------

def test_a_point_on_the_curve_is_at_zero():
    for p in CURVE:
        d = curvecheck.window_distance(CURVE, p)
        assert d["j"] == pytest.approx(0.0, abs=1e-9) == d["low"] == d["high"]


def test_the_same_quality_at_more_rate_reads_the_rate_ratio():
    d = curvecheck.window_distance(CURVE, point(550, 32.0))
    assert d["j"] == pytest.approx(10.0, abs=1e-6)


def test_between_points_the_curve_is_the_bd_rate_pchip():
    from nceval import bdj
    from nceval.pchip import Pchip
    rates, quality = bdj.rd_curve(curvecheck.report.bdj_curve(CURVE), "psnr_yuv")
    expected = 10 ** float(Pchip(quality, [math.log10(r) for r in rates])([33.0])[0])
    d = curvecheck.metric_distance(CURVE, point(expected, 33.0), "psnr_yuv")
    assert d["pct"] == pytest.approx(0.0, abs=1e-9)


def test_out_of_range_has_only_its_monotone_bound_and_the_chord_is_a_diagnostic():
    below = curvecheck.window_distance(CURVE, point(360, 29.0))
    assert below["j"] is None and below["high"] is None
    assert below["low"] == pytest.approx(20.0)  # at least 360 / 300 - 1
    assert below["chord"] is not None
    above = curvecheck.window_distance(CURVE, point(600, 50.0))
    assert above["j"] is None and above["low"] is None and above["high"] == pytest.approx(-50.0)


def test_a_non_finite_score_has_no_figure():
    bad = point(500, 32.0)
    bad["pooled"]["vmaf_v1"] = float("nan")
    assert curvecheck.window_distance(CURVE, bad)["missing"]


def test_worse_quality_at_the_same_rate_never_turns_a_fail_into_a_pass():
    """Review finding 3: past the end interval the old chord rule lost its figure."""
    clips = ["a"]
    verdicts = []
    for db in (30.0, 29.0, 28.5, 28.0, 27.0, 25.0, 20.0):
        cand = {(FAM, KEY, "a", 150): [point(400, db, 300)]}
        m = manifest(clips, rung=300)
        result = curvecheck.judge(base_views(clips), cand, m, 4.0)
        f = curvecheck.pending_followups(result, m)
        cand[(FAM, KEY, "a", 150)].append(point(700, db + 2, 500))
        verdicts.append(curvecheck.judge(base_views(clips), cand, m, 4.0, None, f)["verdict"])
    order = {curvecheck.PASS: 0, curvecheck.INCOMPLETE: 1, curvecheck.FAIL: 2}
    assert verdicts[-1] == curvecheck.FAIL
    assert all(order[b] >= order[a] for a, b in zip(verdicts, verdicts[1:])), verdicts


def test_an_undecided_clip_is_decided_at_its_interior_follow_up_rung():
    assert curvecheck.followup_rung(300, list(LADDER)) == 500
    assert curvecheck.followup_rung(1200, list(LADDER)) == 800
    assert curvecheck.followup_rung(500, list(LADDER)) == 800
    clips = ["a"]
    m = manifest(clips, rung=300)
    cand = {(FAM, KEY, "a", 150): [point(300, 29.0, 300), point(500, 32.0, 500)]}
    first = curvecheck.judge(base_views(clips), cand, m, 4.0)
    assert first["verdict"] == curvecheck.INCOMPLETE
    follow = curvecheck.pending_followups(first, m)
    assert follow == {(FAM, KEY, "a"): 500}
    assert curvecheck.judge(base_views(clips), cand, m, 4.0, None, follow)["verdict"] == \
        curvecheck.PASS


# --- the verdicts ---------------------------------------------------------------------------

CLIPS = [f"c{i}" for i in range(12)]


def test_an_empty_candidate_is_incomplete_not_a_pass():
    """Review finding 1: the real baseline with an empty candidate said pass, 0 clips judged."""
    result = curvecheck.judge(base_views(CLIPS), {}, manifest(CLIPS), 4.0)
    assert result["verdict"] == curvecheck.INCOMPLETE
    assert result["judged_clips"] == 0 and result["expected_clips"] == 12


def test_a_missing_clip_or_600_frame_window_is_incomplete():
    m = manifest(CLIPS, windows=(150, 600))
    base = base_views(CLIPS, (150, 600))
    cand = {k: [point(500, 32.0)] for k in base}
    assert curvecheck.judge(base, cand, m, 4.0)["verdict"] == curvecheck.PASS
    no_clip = {k: v for k, v in cand.items() if k[2] != "c3"}
    assert curvecheck.judge(base, no_clip, m, 4.0)["verdict"] == curvecheck.INCOMPLETE
    no_long = {k: v for k, v in cand.items() if not (k[2] == "c5" and k[3] == 600)}
    out = curvecheck.judge(base, no_long, m, 4.0)
    assert out["verdict"] == curvecheck.INCOMPLETE
    assert out["families"][FAM]["not_judged"] == ["c5"]


def test_an_incomplete_baseline_is_incomplete():
    base = {k: v for k, v in base_views(CLIPS).items() if k[2] != "c7"}
    cand = {k: [point(500, 32.0)] for k in base_views(CLIPS)}
    assert curvecheck.judge(base, cand, manifest(CLIPS), 4.0)["verdict"] == curvecheck.INCOMPLETE


def test_a_proven_failure_stands_whatever_else_is_missing():
    cand = {(FAM, KEY, "c0", 150): [point(600, 32.0)]}
    assert curvecheck.judge(base_views(CLIPS), cand, manifest(CLIPS), 4.0)["verdict"] == \
        curvecheck.FAIL


def test_one_bad_clip_fails_the_family_whatever_the_mean():
    cand = {k: [point(500 * (1.2 if k[2] == "c3" else 0.99), 32.0)]
            for k in base_views(CLIPS)}
    out = curvecheck.judge(base_views(CLIPS), cand, manifest(CLIPS), 4.0)
    f = out["families"][FAM]
    assert out["verdict"] == curvecheck.FAIL and f["over_limit"] == ["c3"]
    assert f["low"] < f["mean"] < f["high"]


def test_the_limit_must_be_finite():
    with pytest.raises(SystemExit):
        curvecheck.judge(base_views(CLIPS), {}, manifest(CLIPS), float("nan"))


def test_paired_main_is_candidate_minus_main_at_the_same_point():
    base = base_views(["a"])
    cand = {k: [point(550, 32.0)] for k in base}
    main = {k: [point(525, 32.0)] for k in base}
    row = curvecheck.judge(base, cand, manifest(["a"]), 4.0, main)["families"][FAM]["clips"]["a"]
    assert row["paired"] == pytest.approx(5.0, abs=1e-6)


def test_a_clip_averages_its_windows_in_log():
    w = {150: {"j": 10.0, "low": 10.0, "high": 10.0, "chord": 10.0},
         600: {"j": -10.0, "low": -10.0, "high": -10.0, "chord": -10.0}}
    assert curvecheck.clip_distance(w, 4.0)["j"] == pytest.approx(100 * (math.sqrt(0.99) - 1))


# --- the plan, the CLI and its exit statuses --------------------------------------------------

def args(**over):
    a = {"codec": ["h264"], "preset": None, "clips": 12, "all": False, "date": "2026-12-04",
         "single_key": True, "limit_pct": 4.0, "baseline": "2026-12-02", "day": "2026-12-03",
         "main_day": None, "dataset": "ours"}
    return argparse.Namespace(**{**a, **over})


needs_history = pytest.mark.skipif(not HISTORY.exists(), reason="the stored history is absent")


@needs_history
def test_the_plan_is_frozen_from_the_planned_jobs_not_the_scores(monkeypatch):
    planned = curvecheck.plan("2026-12-02", args())
    monkeypatch.setattr(curvecheck, "day_points", lambda day, codecs=None, manifest=None: {})
    assert curvecheck.plan("2026-12-02", args()) == planned
    assert len(planned["picks"]) == 12  # 6 presets x (keyed, single key)
    for (family, kind, clip), windows in planned["windows"].items():
        if kind == curvecheck.SINGLE_KEY:
            assert windows == [150, 600]  # both windows, as the report's own-clips row


@needs_history
def test_an_empty_or_unknown_selection_is_refused():
    with pytest.raises(SystemExit) as stop:
        curvecheck.plan("2026-12-02", args(preset=["nonesuch"]))
    assert stop.value.code == curvecheck.EMPTY_EXIT
    with pytest.raises(SystemExit):
        curvecheck.resolve_baseline("2031-01-01")


@needs_history
def test_the_cli_exits_non_zero_on_fail_and_zero_on_pass():
    assert curvecheck.main(["replay", "--day", "2026-12-03", "--baseline", "2026-12-02",
                            "--codec", "h264", "--preset", "medium", "--date",
                            "2026-12-04"]) == curvecheck.EXIT[curvecheck.FAIL]
    assert curvecheck.main(["replay", "--day", "2026-12-02", "--baseline", "2026-12-02",
                            "--codec", "h264", "--preset", "medium", "--date",
                            "2026-12-04"]) == curvecheck.EXIT[curvecheck.PASS]


@needs_history
def test_the_cli_exits_incomplete_when_nothing_was_scored(monkeypatch):
    real = curvecheck.day_points
    monkeypatch.setattr(curvecheck, "day_points",
                        lambda day, codecs=None, manifest=None: {} if day == "2026-12-03" else real(day, codecs))
    assert curvecheck.main(["replay", "--day", "2026-12-03", "--baseline", "2026-12-02",
                            "--codec", "h264", "--preset", "medium", "--date",
                            "2026-12-04"]) == curvecheck.EXIT[curvecheck.INCOMPLETE]


# --- binding scores to the run's builds ------------------------------------------------------

def test_a_score_from_another_build_is_left_out(tmp_path, monkeypatch):
    job = {"id": "r/nanocodec-h264@fast~cand|a|cbr500", "family": "nanocodec-h264@fast~cand"}
    (tmp_path / "jobs.json").write_text(json.dumps([job]))
    stale = {**job, **point(500, 32.0), "family": job["family"], "binary_sha256": "old",
             "input": "a", "frames": 150, "fps": "25/1", "frame_bytes": [1] * 150,
             "window_pooled": {}}
    monkeypatch.setattr(curvecheck.report, "load_series",
                        lambda run, jobs, check_speed: {"pc": {job["id"]: stale}})
    assert curvecheck.run_points(tmp_path, {"cand": "new"}) == {"cand": {}}


def test_a_run_name_stays_inside_the_scratch_root():
    assert curvecheck.run_dir_of("live-1") == curvecheck.ROOT / "live-1"
    for bad in ("../x", "a/b", ".hidden", ""):
        with pytest.raises(SystemExit):
            curvecheck.run_dir_of(bad)


def test_a_lost_unscored_stream_is_coded_again(tmp_path):
    series = tmp_path / "series" / "pc"
    (series / "streams").mkdir(parents=True)
    (series / "streams" / "kept.264").write_bytes(b"x")
    records = [{"id": "kept", "stream": "streams/kept.264"},
               {"id": "scored", "stream": "streams/gone1.264"},
               {"id": "lost", "stream": "streams/gone2.264"}]
    (series / "encodes.jsonl").write_text("".join(json.dumps(r) + "\n" for r in records))
    (series / "scores.jsonl").write_text(json.dumps({"id": "scored", "per_frame": {}}) + "\n")
    assert curvecheck.forget_lost_streams(tmp_path) == 1
    left = [json.loads(x)["id"] for x in (series / "encodes.jsonl").read_text().splitlines()]
    assert left == ["kept", "scored"]


# --- the draw -------------------------------------------------------------------------------

DRAW = {f"{cls}{i}": {"class": cls, "long": i % 2 == 0}
        for cls, n in (("drone", 4), ("static", 5), ("crowd", 4), ("lowlight", 3),
                       ("texture", 4), ("videocall", 5), ("bodycam", 5)) for i in range(n)}


def test_the_draw_holds_every_class_and_the_long_clips_share():
    picked = curvecheck.pick_clips(DRAW, 12, "2026-12-04")
    assert len(picked) == 12 == len(set(picked))
    assert {DRAW[c]["class"] for c in picked} == {c["class"] for c in DRAW.values()}
    share = sum(c["long"] for c in DRAW.values()) / len(DRAW)
    assert abs(sum(DRAW[c]["long"] for c in picked) - 12 * share) <= 1.5


def test_the_draw_rotates_by_day_and_is_fixed_within_one():
    a = curvecheck.pick_clips(DRAW, 12, "2026-12-04")
    assert a == curvecheck.pick_clips(DRAW, 12, "2026-12-04")
    assert any(curvecheck.pick_clips(DRAW, 12, f"2026-12-{d:02}") != a for d in range(5, 12))
    assert curvecheck.pick_clips(DRAW, 40, "2026-12-04") == sorted(DRAW)


def test_the_rungs_rotate_over_the_ladder_and_by_day():
    clips = [f"c{i}" for i in range(12)]
    ladder = {c: list(LADDER) for c in clips}
    picks = curvecheck.rungs(clips, ladder, "2026-12-04", "fam")
    assert {r: list(picks.values()).count(r) for r in LADDER} == {r: 3 for r in LADDER}
    assert any(curvecheck.rungs(clips, ladder, f"2026-12-{d:02}", "fam") != picks
               for d in range(5, 12))


def test_a_clip_without_the_rung_takes_its_nearest():
    picks = curvecheck.rungs(["a", "b"], {"a": list(LADDER), "b": [300, 500]}, "d", "f")
    assert picks["b"] in (300, 500)


def test_a_box_failure_is_no_verdict_not_a_fail(monkeypatch, tmp_path):
    def refused(run, priority):
        raise SystemExit("refused or failed on the box (exit 1)")
    monkeypatch.setattr(curvecheck, "box_encode_and_score", refused)
    with pytest.raises(curvecheck.NoVerdict):
        curvecheck.encode_and_score(tmp_path, "landing")


def test_no_verdict_exits_incomplete(monkeypatch):
    def stopped(a):
        raise curvecheck.NoVerdict("the scorer stopped")
    monkeypatch.setattr(curvecheck, "replay", stopped)
    assert curvecheck.main(["replay", "--day", "2026-12-03"]) == \
        curvecheck.EXIT[curvecheck.INCOMPLETE]


def test_a_run_taken_up_again_gets_its_binaries_back_checked(tmp_path):
    binary = tmp_path / "nanocodec"
    binary.write_bytes(b"build")
    digest = curvecheck.file_sha256(binary)
    run = tmp_path / "run"
    run.mkdir()
    curvecheck.stage_binaries(run, {"cand": binary}, {"cand": digest})
    assert (run / "bin" / "nanocodec-cand").read_bytes() == b"build"
    binary.write_bytes(b"another build")
    (run / "bin" / "nanocodec-cand").unlink()
    with pytest.raises(SystemExit):
        curvecheck.stage_binaries(run, {"cand": binary}, {"cand": digest})


def test_a_rounding_hair_past_the_end_is_at_the_end():
    for p, db in ((CURVE[0], 30.0 - 1e-12), (CURVE[-1], 36.0 + 1e-12)):
        d = curvecheck.window_distance(CURVE, point(p["kbps_coded"], db, p["rung"]))
        assert d["j"] == pytest.approx(0.0, abs=1e-6)


def test_a_missing_baseline_rung_is_incomplete_not_a_reversed_verdict():
    """Review 2 finding 1: without its interior rungs a +10 % FAIL read -42 % and passed."""
    curve = [point(r, db, r) for r, db in zip(LADDER, (30.0, 35.0, 35.5, 36.0))]
    cand = {(FAM, KEY, "a", 150): [point(550, 35.0, 500)]}
    full = curvecheck.judge({(FAM, KEY, "a", 150): curve}, cand, manifest(["a"]), 4.0)
    assert full["verdict"] == curvecheck.FAIL
    assert full["families"][FAM]["clips"]["a"]["j"] == pytest.approx(10.0, abs=1e-6)
    ends = [curve[0], curve[-1]]
    out = curvecheck.judge({(FAM, KEY, "a", 150): ends}, cand, manifest(["a"]), 4.0)
    assert out["verdict"] == curvecheck.INCOMPLETE


def test_a_requested_main_without_points_is_incomplete_unless_the_candidate_fails():
    """Review 2 finding 3."""
    base = base_views(CLIPS)
    same = {k: [point(500, 32.0)] for k in base}
    assert curvecheck.judge(base, same, manifest(CLIPS), 4.0, {})["verdict"] == \
        curvecheck.INCOMPLETE
    worse = {k: [point(600, 32.0)] for k in base}
    assert curvecheck.judge(base, worse, manifest(CLIPS), 4.0, {})["verdict"] == curvecheck.FAIL
    assert curvecheck.judge(base, same, manifest(CLIPS), 4.0, same)["verdict"] == \
        curvecheck.PASS


def write_jsonl(path, rows):
    path.write_text("".join(json.dumps(r) + "\n" for r in rows))


def test_a_score_of_another_jobs_stream_is_left_out_through_the_loader(tmp_path):
    """Review 2 finding 2: the loader takes a score whose stream is any of the series'."""
    family = "nanocodec-h264@fast~cand"
    jobs = [{"id": f"r/{family}|{c}|cbr500", "family": family, "input": c, "frames": 150,
             "windows": [150], "fps": "25/1", "w": 64, "h": 64, "rung": 500} for c in "AB"]
    (tmp_path / "jobs.json").write_text(json.dumps(jobs))
    series = tmp_path / "series" / "pc"
    series.mkdir(parents=True)
    write_jsonl(series / "encodes.jsonl",
                [{"id": j["id"], "family": family, "series": "pc", "stream_sha256": sha,
                  "binary_sha256": "build", "frame_bytes": [100] * 150}
                 for j, sha in zip(jobs, ("a", "b"))])
    pooled = point(500, 32.0)["pooled"]
    write_jsonl(series / "scores.jsonl",
                [{"id": j["id"], "family": family, "series": "pc", "stream_sha256": "b",
                  "pooled": pooled, "window_pooled": {}} for j in jobs])
    sides = curvecheck.run_points(tmp_path, {"cand": "build"})
    assert {p["input"] for p in sides["cand"].values()} == {"B"}
    write_jsonl(series / "scores.jsonl",
                [{"id": j["id"], "family": family, "series": "pc", "stream_sha256": sha,
                  "pooled": pooled, "window_pooled": {}} for j, sha in zip(jobs, "ab")])
    assert {p["input"] for p in curvecheck.run_points(tmp_path, {"cand": "build"})["cand"]
            .values()} == {"A", "B"}
    assert curvecheck.run_points(tmp_path, {"cand": "another"}) == {"cand": {}}


def test_the_manifest_binds_the_effective_commands(monkeypatch, tmp_path):
    """Review 2 finding 4: a corrected plan under the same day and commit is another run."""
    job = {"id": "j", "argv": ["{BIN}/x", "--bitrate", "178"], "input": "a", "frames": 150,
           "windows": [150], "w": 64, "h": 64, "fps": "25/1", "kbps": 178, "rung": 300,
           "keyint": 150, "codec": "h264"}
    m = {"ladders": {(FAM, KEY, "a"): [300]}}
    monkeypatch.setattr(curvecheck, "templates_of",
                        lambda day: {(FAM, KEY, "a", 300): (tmp_path, job)})
    first = curvecheck.jobs_digest("d", m)
    job["argv"] = ["{BIN}/x", "--bitrate", "180"]
    assert curvecheck.jobs_digest("d", m) != first


def test_a_fill_planning_a_job_for_another_commit_is_refused(monkeypatch, tmp_path):
    runs = []
    for name, commit in (("one", "c1"), ("two", "c2")):
        run = tmp_path / name
        run.mkdir()
        (run / "jobs.json").write_text(json.dumps([{
            "id": "x", "family": "nanocodec-h264@fast~2026-12-02", "codec": "h264",
            "history_day": "2026-12-02", "history_commit": commit}]))
        runs.append(run)
    monkeypatch.setattr(curvecheck, "day_runs", lambda day: runs)
    with pytest.raises(SystemExit):
        curvecheck.day_jobs("2026-12-02")


# --- review 3 -------------------------------------------------------------------------------

def history_run(tmp_path, streams, scored, kbps=(20, 20)):
    """A stored history run of two jobs A and B of one day, coding `streams` at `kbps` and
    scored as `scored` (stream SHA-256 per job), each at the curve's 500 kbps quality."""
    family = "nanocodec-h264@fast~2026-12-02"
    jobs = [{"id": f"h/{family}|{c}|cbr500", "family": family, "input": c, "frames": 150,
             "windows": [150], "fps": "25/1", "w": 64, "h": 64, "rung": 500, "codec": "h264",
             "history_day": "2026-12-02", "history_commit": "c"} for c in "AB"]
    run = tmp_path / "bp4-fasthist-2026-12-02-c8i"
    series = run / "series" / curvecheck.SERIES
    series.mkdir(parents=True)
    (run / "jobs.json").write_text(json.dumps(jobs))
    write_jsonl(series / "encodes.jsonl",
                [{"id": j["id"], "family": family, "series": curvecheck.SERIES,
                  "stream_sha256": sha, "frame_bytes": [rate * 1000 // 8 // 25] * 150}
                 for j, sha, rate in zip(jobs, streams, kbps)])
    write_jsonl(series / "scores.jsonl",
                [{"id": j["id"], "family": family, "series": curvecheck.SERIES,
                  "stream_sha256": sha, "pooled": point(500, 32.0)["pooled"],
                  "window_pooled": {}} for j, sha in zip(jobs, scored)])
    return run, jobs


def test_a_stored_score_of_another_jobs_stream_is_left_out(tmp_path, monkeypatch):
    """Review 3 finding 1: the history reader took job B's score for job A."""
    run, jobs = history_run(tmp_path, "ab", "bb")
    monkeypatch.setattr(curvecheck, "day_jobs", lambda day, codecs=None: [(run, j) for j in jobs])
    assert {p["input"] for p in curvecheck.day_points("2026-12-02").values()} == {"B"}


def test_stored_jobs_with_identical_streams_keep_their_points(tmp_path, monkeypatch):
    run, jobs = history_run(tmp_path, "ss", "ss")
    monkeypatch.setattr(curvecheck, "day_jobs", lambda day, codecs=None: [(run, j) for j in jobs])
    assert {p["input"] for p in curvecheck.day_points("2026-12-02").values()} == {"A", "B"}


def test_a_main_missing_its_follow_up_is_incomplete_not_pass():
    """Review 3 finding 3: main's first-rung verdict stood in for its missing follow-up."""
    m = manifest(["a"], rung=300)
    base = base_views(["a"])
    cand = {(FAM, KEY, "a", 150): [point(300, 29.0, 300), point(500, 32.0, 500)]}
    main = {(FAM, KEY, "a", 150): [point(300, 30.0, 300)]}
    first = curvecheck.judge(base, cand, m, 4.0, main)
    follow = curvecheck.pending_followups(first, m)
    assert follow == {(FAM, KEY, "a"): 500}
    out = curvecheck.judge(base, cand, m, 4.0, main, follow)
    assert out["verdict"] == curvecheck.INCOMPLETE
    assert out["families"][FAM]["main_missing"] == ["a"]
    worse = {(FAM, KEY, "a", 150): [point(300, 29.0, 300), point(600, 32.0, 500)]}
    assert curvecheck.judge(base, worse, m, 4.0, main, follow)["verdict"] == curvecheck.FAIL
    full = {(FAM, KEY, "a", 150): [point(300, 30.0, 300), point(525, 32.0, 500)]}
    out = curvecheck.judge(base, cand, m, 4.0, full, follow)
    assert out["verdict"] == curvecheck.PASS
    assert out["families"][FAM]["clips"]["a"]["paired"] == pytest.approx(-5.0, abs=1e-6)


def windowed_point(clip, rung, family=f"{FAM}~2026-12-03"):
    return {**point(rung, 32.0, rung), "id": f"{family}|{clip}|cbr{rung}", "family": family,
            "input": clip, "frames": 600, "windows": [150, 600], "fps": "25/1",
            "frame_bytes": [rung * 125 // 25] * 600,
            "window_pooled": {150: point(rung, 32.0)["pooled"]}}


def test_a_refused_point_the_check_does_not_use_never_stops_it():
    """Review 3 finding 4: an unselected point's defect turned a proven FAIL into exit 3."""
    m = manifest(["a"], windows=(150, 600))
    unused = windowed_point("z", 500)
    unused["window_pooled"] = {}
    used = windowed_point("a", 500)
    out = curvecheck.views({unused["id"]: unused, used["id"]: used}, m)
    assert set(out) == {(FAM, KEY, "a", 150), (FAM, KEY, "a", 600)}


def test_a_refused_selected_point_stays_local_to_its_clip():
    m = manifest(["a", "b"], windows=(150, 600))
    bad, good = windowed_point("a", 500), windowed_point("b", 500)
    bad["window_pooled"] = {}
    out = curvecheck.views({bad["id"]: bad, good["id"]: good}, m)
    assert set(out) == {(FAM, KEY, "b", 150), (FAM, KEY, "b", 600)}


@needs_history
def test_an_unselected_presets_defect_keeps_the_real_failure(monkeypatch):
    """Review 3 finding 4, on the stored days: December 3 medium fails against December 2;
    removing the short-window pool of a veryfast point must not make it exit 3."""
    real = curvecheck.day_points

    def defective(day, codecs=None, manifest=None):
        points = real(day, codecs, manifest)
        if day == "2026-12-03":
            for p in points.values():
                if "@veryfast~" in p["family"] and "shooting053" in p["input"] and \
                        p["rung"] == 500 and len(curvecheck.report.served_windows(p)) > 1:
                    p["window_pooled"] = {}
        return points
    monkeypatch.setattr(curvecheck, "day_points", defective)
    assert curvecheck.main(["replay", "--day", "2026-12-03", "--baseline", "2026-12-02",
                            "--codec", "h264", "--preset", "medium", "--date",
                            "2026-12-04"]) == curvecheck.EXIT[curvecheck.FAIL]


RUN_ARGS = ["run", "--commit", "x", "--codec", "h264", "--baseline", "2026-12-02",
            "--date", "2026-12-04", "--dataset", "ours", "--name", "t"]


@pytest.fixture
def live(monkeypatch, tmp_path):
    """`run` with the plan, builds and history stubbed: the box, scorer and judge as given."""
    import build_cache
    import pool_ab
    binary = tmp_path / "nanocodec"
    binary.write_bytes(b"build")
    monkeypatch.setattr(curvecheck, "ROOT", tmp_path / "runs")
    monkeypatch.setattr(curvecheck, "LEDGER", tmp_path / "ledger.jsonl")
    monkeypatch.setattr(curvecheck.retention, "ensure_entry_marker", lambda path: None)
    monkeypatch.setattr(curvecheck, "resolve_baseline", lambda name, codecs=None: name)
    monkeypatch.setattr(curvecheck, "day_commit", lambda day: "c")
    monkeypatch.setattr(curvecheck, "plan", lambda baseline, a: manifest(["a"]))
    monkeypatch.setattr(curvecheck, "run_manifest", lambda *args: {"m": 1})
    monkeypatch.setattr(curvecheck, "templates_of", lambda baseline: {
        (FAM, KEY, "a", r): (tmp_path, {"family": FAM, "frames": 150, "w": 960, "h": 540})
        for r in LADDER})
    monkeypatch.setattr(build_cache, "binary_arg", lambda commit: binary)
    monkeypatch.setattr(pool_ab, "prune_dead_runs", lambda root: None)

    def make_run(run, *args):
        (run / "series" / "pc").mkdir(parents=True)
        (run / "jobs.json").write_text("[]")
    monkeypatch.setattr(curvecheck, "make_run", make_run)
    monkeypatch.setattr(curvecheck, "stream_identity",
                        lambda run: {"coded": 0, "identical": 0, "different": []})
    return tmp_path


def ledger(tmp_path):
    return [json.loads(x) for x in (tmp_path / "ledger.jsonl").read_text().splitlines()]


def test_a_failing_gpu_scorer_is_incomplete_with_a_ledger_row(live, monkeypatch):
    """Review 3 finding 2: the scorer's CalledProcessError reached the CLI as status 1."""
    import subprocess

    import pool_ab
    real_run = subprocess.run
    monkeypatch.setattr(curvecheck, "day_points", lambda day, codecs=None, manifest=None: {})
    monkeypatch.setattr(pool_ab, "encode_on_box", lambda *args, **kw: None)
    monkeypatch.setattr(pool_ab.refcache, "stage", lambda *args: None)
    monkeypatch.setattr(pool_ab, "staged_source", lambda run, clip: run)
    monkeypatch.setattr(pool_ab.subprocess, "run",
                        lambda argv, **kw: real_run(["false"], **{**kw, "env": None}))
    job = {"w": 64, "h": 64, "frames": 150}
    monkeypatch.setattr(pool_ab, "score", lambda run, priority, env, root: pool_ab.score_chunk(
        run, {"a": job}, ["a"], ["id"], env=env))
    assert curvecheck.main(RUN_ARGS) == curvecheck.EXIT[curvecheck.INCOMPLETE]
    row, = ledger(live)
    assert row["verdict"] == curvecheck.INCOMPLETE and "exit 1" in row["cause"]


def test_partial_scores_of_an_interrupted_pass_still_prove_a_failure(live, monkeypatch):
    """Review 3 finding 4: valid scores of an interrupted first pass were never examined."""
    def interrupted(run, priority):
        raise SystemExit("the scorer stopped (exit 1)")
    monkeypatch.setattr(curvecheck, "box_encode_and_score", interrupted)
    monkeypatch.setattr(curvecheck, "day_points", lambda day, codecs=None, manifest=None: base_views(["a"]))
    monkeypatch.setattr(curvecheck, "views", lambda points, m=None: points)
    monkeypatch.setattr(curvecheck, "run_points", lambda run, builds: {
        "cand": {(FAM, KEY, "a", 150): [point(600, 32.0)]}})
    assert curvecheck.main(RUN_ARGS) == curvecheck.EXIT[curvecheck.FAIL]
    row, = ledger(live)
    assert row["verdict"] == curvecheck.FAIL and "scorer stopped" in row["cause"]
    monkeypatch.setattr(curvecheck, "run_points", lambda run, builds: {
        "cand": {(FAM, KEY, "a", 150): [point(500, 32.0)]}})
    assert curvecheck.main(RUN_ARGS[:-1] + ["t2"]) == curvecheck.EXIT[curvecheck.INCOMPLETE]
    assert ledger(live)[-1]["verdict"] == curvecheck.INCOMPLETE


def judged_day(tmp_path, monkeypatch, selected, b_kbps):
    """Review 4: job A's score names a stream absent from the series (a stale score); B's is
    its own. The verdict of the day's points read from the raw records, `selected` clips."""
    run, jobs = history_run(tmp_path, "ab", ("stale", "b"), (500, b_kbps))
    monkeypatch.setattr(curvecheck, "day_jobs", lambda day, codecs=None: [(run, j) for j in jobs])
    m = manifest(selected)
    cand = curvecheck.views(curvecheck.day_points("2026-12-02", None, m), m)
    return curvecheck.judge(base_views(selected), cand, m, 4.0)["verdict"]


@pytest.mark.parametrize("selected", [["B"], ["A", "B"]])
def test_a_stale_score_never_hides_a_measured_failure(tmp_path, monkeypatch, selected):
    """Review 4: the loader refused the whole series for A's absent stream, before the plan
    and the same-job check saw B (over the limit: 600 kbps at the 500 kbps quality)."""
    assert judged_day(tmp_path, monkeypatch, selected, 600) == curvecheck.FAIL


def test_a_stale_score_on_an_unselected_clip_leaves_the_rest_judged(tmp_path, monkeypatch):
    assert judged_day(tmp_path, monkeypatch, ["B"], 500) == curvecheck.PASS


def test_a_selected_clip_whose_score_is_stale_is_incomplete(tmp_path, monkeypatch):
    assert judged_day(tmp_path, monkeypatch, ["A", "B"], 500) == curvecheck.INCOMPLETE


def test_a_live_score_of_an_absent_stream_leaves_the_other_points(tmp_path):
    """Review 4: the same refusal hid a live pass's other points (an interrupted first pass)."""
    family = "nanocodec-h264@fast~cand"
    jobs = [{"id": f"r/{family}|{c}|cbr500", "family": family, "input": c, "frames": 150,
             "windows": [150], "fps": "25/1", "w": 64, "h": 64, "rung": 500} for c in "AB"]
    (tmp_path / "jobs.json").write_text(json.dumps(jobs))
    series = tmp_path / "series" / "pc"
    series.mkdir(parents=True)
    write_jsonl(series / "encodes.jsonl",
                [{"id": j["id"], "family": family, "series": "pc", "stream_sha256": sha,
                  "binary_sha256": "build", "frame_bytes": [100] * 150}
                 for j, sha in zip(jobs, "ab")])
    write_jsonl(series / "scores.jsonl",
                [{"id": j["id"], "family": family, "series": "pc", "stream_sha256": sha,
                  "pooled": point(500, 32.0)["pooled"], "window_pooled": {}}
                 for j, sha in zip(jobs, ("stale", "b"))])
    sides = curvecheck.run_points(tmp_path, {"cand": "build"})
    assert {p["input"] for p in sides["cand"].values()} == {"B"}
