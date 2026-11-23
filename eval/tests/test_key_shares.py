"""The key shares every acceptance screen measures (nceval.key_shares)."""
import argparse
import sys
from pathlib import Path

import pytest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from nceval import interval, key_shares


def stats(mean, half=0.2, n=10):
    return {"mean": mean, "lo": mean - half, "hi": mean + half, "n": n, "confidence": 0.9}


def test_shares_are_periodic_keys_in_frames_with_two_periodic_keys_at_least():
    short, long = key_shares.shares()
    assert (short.period, short.window) == (150, 600)  # keys at 0, 150, 300, 450
    assert (long.period, long.window) == (300, 900)  # keys at 0, 300, 600
    for share in (short, long):
        assert (share.window - 1) // share.period >= key_shares.MIN_PERIODIC_KEYS


def test_the_owner_minimum_cannot_be_left_out():
    with pytest.raises(ValueError, match="1/300"):
        key_shares.shares([150])
    assert [s.period for s in key_shares.parse_periods("300,150,600")] == [150, 300, 600]


def test_dcpu_is_given_per_share_or_once_for_every_share_with_a_warning():
    chosen = key_shares.shares()
    assert key_shares.parse_dcpu("150=2.5,300=1", chosen) == {150: 2.5, 300: 1.0}
    assert key_shares.parse_dcpu("1.5", chosen) == {150: 1.5, 300: 1.5}
    assert key_shares.parse_dcpu(None, chosen) == {150: None, 300: None}
    assert key_shares.uniform_dcpu_warning("1.5") and not key_shares.uniform_dcpu_warning(
        "150=1,300=1")
    with pytest.raises(ValueError, match="1/300"):
        key_shares.parse_dcpu("150=2", chosen)


def test_apply_dcpu_gives_the_short_levels_the_150_share():
    args = argparse.Namespace(dcpu="150=3,300=1", key_shares=None)
    key_shares.apply_dcpu(args)
    assert args.dcpu == 3.0 and args.dcpu_shares == {150: 3.0, 300: 1.0}


def test_a_loss_at_either_share_is_worse_whatever_the_mean():
    decision, combined, each = key_shares.judge({150: stats(-3.0), 300: stats(1.0)}, final=True)
    assert each == {150: interval.BETTER, 300: interval.WORSE}
    assert decision == interval.WORSE and combined["mean"] == pytest.approx(-1.0)


def test_the_verdict_is_on_the_equal_weight_mean_of_the_shares():
    decision, combined, _ = key_shares.judge({150: stats(-0.6), 300: stats(-0.2)}, final=True)
    assert combined["mean"] == pytest.approx(-0.4)
    assert combined["hi"] - combined["mean"] == pytest.approx((2 * 0.2 ** 2) ** 0.5 / 2)
    assert decision == interval.BETTER
    missing = key_shares.combined_stats({150: stats(-0.6), 300: {**stats(0), "mean": None}})
    assert missing["mean"] is None


def test_the_long_window_level_measures_and_charges_every_share(monkeypatch):
    from nceval import decision_cpu, levels
    from nceval.clips import Clip
    clip = lambda name, frames: Clip(name=name, yuv=Path(f"/x/{name}.yuv"), width=64,
                                     height=64, fps=25.0, frames=frames, source_kbps=1e4,
                                     content_class="crowd", split="train", family=name,
                                     start_frame=40)
    drawn = [clip("a", 900), clip("b", 900), clip("c", 600), clip("d", 300)]
    calls = []

    def measure_level(runner, families, clips, frames, level, estimator, args, key_frames=None):
        calls.append(([c.name for c in clips], frames, key_frames,
                      {c.start_frame for c in clips}))
        loss = 0.4 if key_frames == 300 else -0.4  # the change gains at 1/150 only
        return {"stage": level, "estimator": levels.SINGLE,
                "per_clip": {c.name: {"class": "crowd", "quality": loss + 0.01 * i,
                                      "quality_low": loss + 0.01 * i}
                             for i, c in enumerate(clips)}}
    monkeypatch.setattr(levels, "measure_level", measure_level)
    monkeypatch.setattr(levels, "add_periodic_pulse", lambda *a: None)
    monkeypatch.setattr(levels.jreal, "summarise", lambda rows: {})
    monkeypatch.setattr(levels.jreal, "objective", lambda *a: {"guards": []})
    measured = decision_cpu.Charge("d", {"f600-k150": 2.0, "f900-k300": 0.0}, "test")
    args = argparse.Namespace(frames="150", final_estimator=levels.SINGLE, k=0.5, dcpu=None,
                              cpu=measured, key_shares=None)
    result = levels.share_level(None, (None, None), drawn, "final", args)
    # frames, not seconds, at 25 fps; each share on the clips its window fits, from frame 0
    assert calls == [(["a", "b", "c"], 600, 150, {0}), (["a", "b"], 900, 300, {0})]
    assert result["share_results"][150]["dcpu"] == 2.0  # CPU charged at its own share
    assert result["shares"][150]["mean"] == pytest.approx(-0.4 + 0.01 + 0.5 * 2.0)
    assert result["decision"] == interval.WORSE  # loses at 1/150 once its CPU is charged
