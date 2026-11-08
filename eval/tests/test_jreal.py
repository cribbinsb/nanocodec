"""J_real: temporal terms, robust aggregation, guards and decisions."""
import sys
from pathlib import Path

import pytest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from nceval import jreal  # noqa: E402

RATES = (150.0, 300.0, 600.0, 1200.0)


def curve(scale=1.0, quality_shift=0.0, flicker=0.3, pulse=1.0, worst_drop=1.0):
    """A plausible CBR curve; `scale` multiplies the achieved rates."""
    points = []
    for i, rate in enumerate(RATES):
        psnr = 32.0 + 3 * i + quality_shift
        points.append({"kbps": rate * scale, "psnr_yuv": psnr, "vmaf_neg": 50.0 + 10 * i,
                       "vmaf_v1": 55.0 + 10 * i, "ms_ssim": 1 - 0.05 / (i + 1),
                       "worst_psnr_y": psnr - worst_drop, "worst_vmaf_neg": 45.0 + 10 * i,
                       "flicker_psnr_y": flicker, "key_pulse_psnr_y": pulse})
    return points


def test_temporal_stats_exclude_the_key_frame():
    psnr = [45.0] + [40.0, 39.0, 41.0, 38.0] * 25
    vmaf = [99.0] + [80.0] * 99 + [10.0]
    keys = [True] + [False] * 100
    stats = jreal.temporal_stats(psnr, vmaf, keys)
    assert stats["worst_psnr_y"] == 38.0  # 1% of 100 P frames: the single worst
    assert stats["worst_vmaf_neg"] == 10.0
    assert stats["key_pulse_psnr_y"] == pytest.approx(45.0 - 39.5)
    # the pair (0, 1) touches the key frame and is skipped; the cadence steps
    # are 1, 2, 3, 2 dB
    assert stats["flicker_psnr_y"] == pytest.approx(2.0)


def test_compare_clip_reports_every_term():
    terms = jreal.compare_clip(curve(), curve(scale=0.9, flicker=0.5, pulse=-3.0))
    for metric in jreal.REPORTED_METRICS:
        assert terms[f"bd_{metric}"] == pytest.approx(-10.0, abs=0.1)
        assert terms[f"low_{metric}"] == pytest.approx(-10.0, abs=0.1)
    assert terms["quality"] == pytest.approx(-10.0, abs=0.1)
    assert terms["d_flicker_psnr_y"] == pytest.approx(0.2)
    assert terms["d_pulse_psnr_y"] == pytest.approx(2.0)  # |pulse| compared


def test_aggregate_is_class_balanced_with_median_and_missing():
    rows = {"s1": {"class": "static", "quality": -30.0},
            "s2": {"class": "static", "quality": -30.0},
            "s3": {"class": "static", "quality": -30.0},
            "p1": {"class": "pan", "quality": 2.0},
            "c1": {"class": "crowd", "quality": None}}
    agg = jreal.aggregate(rows, "quality")
    assert agg["balanced"] == pytest.approx(-14.0)  # static and pan weigh the same
    assert agg["mean"] == pytest.approx(-22.0)
    assert agg["median"] == -30.0
    assert agg["worse"] == 1 and agg["missing"] == ["c1"]


def summary_for(test_curve, classes=("static", "pan")):
    rows = {f"{c}{i}": {"class": c, **jreal.compare_clip(curve(), test_curve)}
            for c in classes for i in range(2)}
    return jreal.summarise(rows)


def test_clear_gain_is_better():
    verdict = jreal.objective(summary_for(curve(scale=0.9)))
    assert verdict["decision"] == "better" and verdict["j_real"] == pytest.approx(-10.0, abs=0.1)


def test_cpu_term_can_turn_a_gain_into_a_loss():
    verdict = jreal.objective(summary_for(curve(scale=0.97)), dcpu_pct=10.0)
    assert verdict["decision"] == "worse"


def test_mean_gain_with_worse_flicker_is_rejected():
    verdict = jreal.objective(summary_for(curve(scale=0.9, flicker=0.6)))
    assert verdict["decision"] == "worse"
    assert any("flicker" in g for g in verdict["guards"])


def test_mean_gain_with_worse_worst_frames_is_rejected():
    verdict = jreal.objective(summary_for(curve(scale=0.95, worst_drop=3.0)))
    assert verdict["decision"] == "worse"
    assert any("worst_psnr_y" in g for g in verdict["guards"])


def test_flicker_guard_only_moves_a_proxy_stage_on():
    verdict = jreal.objective(summary_for(curve(scale=0.9, flicker=0.6)), sigma=1.0)
    assert verdict["decision"] == "ambiguous"


def test_one_class_over_the_guard_is_rejected():
    rows = {"s": {"class": "static", **jreal.compare_clip(curve(), curve(scale=0.7))},
            "p": {"class": "pan", **jreal.compare_clip(curve(), curve(scale=1.05))}}
    verdict = jreal.objective(jreal.summarise(rows))
    assert verdict["j_real"] < 0 and verdict["decision"] == "worse"


def test_weaknesses_rank_the_worst_cells():
    rows = {"s": {"class": "static", **jreal.compare_clip(curve(), curve(scale=1.02))},
            "p": {"class": "pan", **jreal.compare_clip(curve(), curve(scale=1.10, flicker=0.4))}}
    cells = jreal.weaknesses(jreal.summarise(rows))
    assert cells[0][0] == "pan"
    assert ("pan", "d_flicker_psnr_y", pytest.approx(0.1)) in cells
    assert ("static", "quality", pytest.approx(2.0, abs=0.1)) in cells
