"""tools/bench/curvecheck.py: the distance to a stored curve, the draw and the verdict."""
import math
import sys
from pathlib import Path

import pytest

REPO = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO / "tools" / "bench"))
import curvecheck  # noqa: E402

PLANES = ("psnr_y", "psnr_u", "psnr_v")


def point(kbps, db, vmaf=None, ssim_db=None, rung=500):
    """A point whose three metrics rise together: PSNR (all planes) `db`, VMAF and MS-SSIM
    (in dB) offset from it."""
    vmaf = db * 2 if vmaf is None else vmaf
    ssim_db = db / 2 if ssim_db is None else ssim_db
    pooled = {**{p: db for p in PLANES}, "vmaf_v1": vmaf, "ms_ssim": 1 - 10 ** (-ssim_db / 10)}
    return {"kbps_coded": kbps, "pooled": pooled, "rung": rung, "family": "f", "id": f"{kbps}"}


CURVE = [point(300, 30.0), point(500, 32.0), point(800, 34.0), point(1200, 36.0)]


def test_a_point_on_the_curve_is_at_zero():
    for p in CURVE:
        d = curvecheck.window_distance(CURVE, p)
        assert d["j"] == pytest.approx(0.0, abs=1e-9) and not d["extrapolated"]


def test_the_same_quality_at_more_rate_reads_the_rate_ratio():
    d = curvecheck.window_distance(CURVE, point(550, 32.0))
    assert d["j"] == pytest.approx(10.0, abs=1e-6)
    for m in d["metrics"].values():
        assert m["pct"] == pytest.approx(10.0, abs=1e-6)


def test_between_points_the_curve_is_the_bd_rate_pchip():
    from nceval.pchip import Pchip
    from nceval import bdj
    q = 33.0
    rates, quality = bdj.rd_curve(curvecheck.report.bdj_curve(CURVE), "psnr_yuv")
    expected = 10 ** float(Pchip(quality, [math.log10(r) for r in rates])([q])[0])
    d = curvecheck.metric_distance(CURVE, point(expected, q), "psnr_yuv")
    assert d["pct"] == pytest.approx(0.0, abs=1e-9)


def test_just_past_an_end_reads_the_end_chord_and_says_so():
    # 1 dB below the lowest point, the end chord (2 dB per log10(500/300)) gives its rate
    chord = 10 ** (math.log10(300) - 0.5 * math.log10(500 / 300))
    d = curvecheck.window_distance(CURVE, point(chord * 1.2, 29.0))
    assert d["extrapolated"] and d["j"] == pytest.approx(20.0, abs=1e-6)


def test_far_out_of_range_is_flagged_with_its_one_sided_bound():
    d = curvecheck.window_distance(CURVE, point(360, 20.0))
    assert d["j"] is None and d["high"] is None
    assert d["low"] == pytest.approx(20.0)  # at least 360 / 300 - 1
    for m in d["metrics"].values():
        assert m["range"] == "below"
    above = curvecheck.window_distance(CURVE, point(600, 50.0))
    assert above["j"] is None and above["low"] is None and above["high"] == pytest.approx(-50.0)


def test_a_clip_averages_its_windows_in_log_and_keeps_bounds():
    clip = curvecheck.clip_distance({150: {"j": 10.0, "low": 10.0, "high": 10.0},
                                     600: {"j": -10.0, "low": -10.0, "high": -10.0}})
    assert clip["j"] == pytest.approx(100 * (math.sqrt(1.1 * 0.9) - 1))
    out = curvecheck.clip_distance({150: {"j": None, "low": 8.0, "high": None},
                                    600: {"j": 2.0, "low": 2.0, "high": 2.0}})
    assert out["j"] is None and out["low"] > 0 and out["high"] is None


def test_the_per_clip_limit_counts_a_provable_excess():
    assert curvecheck.over_limit({"j": 3.5, "low": 3.5}, 3.0)
    assert not curvecheck.over_limit({"j": 2.9, "low": 2.9}, 3.0)
    assert curvecheck.over_limit({"j": None, "low": 4.0}, 3.0)
    assert not curvecheck.over_limit({"j": None, "low": None, "high": -1.0}, 3.0)


def test_one_bad_clip_fails_the_family_whatever_the_mean():
    picks = {("nanocodec-h264@fast", "key"): {f"c{i}": 500 for i in range(12)}}
    base = {("nanocodec-h264@fast", "key", f"c{i}", 150): CURVE for i in range(12)}
    cand = {k: [point(500 * (1.2 if k[2] == "c3" else 0.99), 32.0)] for k in base}
    out = curvecheck.judge(base, cand, picks, 3.0)["nanocodec-h264@fast"]
    assert out["verdict"] == "FAIL" and out["over_limit"] == ["c3"]
    assert out["low"] < out["mean"] < out["high"]


def test_paired_main_is_candidate_minus_main_at_the_same_point():
    picks = {("nanocodec-h264@fast", "key"): {"a": 500}}
    base = {("nanocodec-h264@fast", "key", "a", 150): CURVE}
    cand = {k: [point(550, 32.0)] for k in base}
    main = {k: [point(525, 32.0)] for k in base}
    row = curvecheck.judge(base, cand, picks, 3.0, main)["nanocodec-h264@fast"]["clips"]["a"]
    assert row["paired"] == pytest.approx(5.0, abs=1e-6)


CLIPS = {f"{cls}{i}": {"class": cls, "long": i % 2 == 0}
         for cls, n in (("drone", 4), ("static", 5), ("crowd", 4), ("lowlight", 3),
                        ("texture", 4), ("videocall", 5), ("bodycam", 5)) for i in range(n)}


def test_the_draw_holds_every_class_and_the_long_clips_share():
    picked = curvecheck.pick_clips(CLIPS, 12, "2026-12-04")
    assert len(picked) == 12 == len(set(picked))
    assert {CLIPS[c]["class"] for c in picked} == {c["class"] for c in CLIPS.values()}
    share = sum(c["long"] for c in CLIPS.values()) / len(CLIPS)
    assert abs(sum(CLIPS[c]["long"] for c in picked) - 12 * share) <= 1.5


def test_the_draw_rotates_by_day_and_is_fixed_within_one():
    a = curvecheck.pick_clips(CLIPS, 12, "2026-12-04")
    assert a == curvecheck.pick_clips(CLIPS, 12, "2026-12-04")
    assert any(curvecheck.pick_clips(CLIPS, 12, f"2026-12-{d:02}") != a for d in range(5, 12))
    assert curvecheck.pick_clips(CLIPS, 40, "2026-12-04") == sorted(CLIPS)


def test_the_rungs_rotate_over_the_ladder_and_by_day():
    clips = [f"c{i}" for i in range(12)]
    ladder = {c: [300, 500, 800, 1200] for c in clips}
    picks = curvecheck.rungs(clips, ladder, "2026-12-04", "fam")
    counts = {r: list(picks.values()).count(r) for r in (300, 500, 800, 1200)}
    assert counts == {300: 3, 500: 3, 800: 3, 1200: 3}
    assert any(curvecheck.rungs(clips, ladder, f"2026-12-{d:02}", "fam") != picks
               for d in range(5, 12))


def test_a_clip_without_the_rung_takes_its_nearest():
    picks = curvecheck.rungs(["a", "b"], {"a": [300, 500, 800, 1200], "b": [300, 500]},
                             "d", "f")
    assert picks["b"] in (300, 500)
