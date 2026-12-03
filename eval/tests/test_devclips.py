"""nceval.devclips: the dev tools' clips. The fast loop's sample is half the fixed hard list
and half the day's stratified draw, covers every class when it can, rotates daily, and never
holds a sealed clip; the whole graded dev pool leaves sealed sets out."""
from types import SimpleNamespace

import pytest

from nceval import devclips

CLASSES = {"crowd": 12, "static": 10, "pan": 8, "videocall": 6, "bodycam": 5, "lowlight": 5,
           "texture": 3, "drone": 2}


def fake_pool() -> list:
    """Two clips per family, the families per class of CLASSES (a small pool's mix)."""
    return [SimpleNamespace(name=f"{cls}_{f}_{m}", family=f"{cls}-{f}", content_class=cls,
                            width=1280, height=720, fps=30.0, source_kbps=9000.0,
                            frames=900 if m else 150, grade="A")
            for cls, families in CLASSES.items() for f in range(families) for m in range(2)]


@pytest.fixture
def pool(monkeypatch):
    clips = fake_pool()
    hard = [{"name": f"{cls}_0_1", "why": "hard"} for cls in CLASSES]
    hard += [{"name": f"{cls}_1_0", "why": "hard too"} for cls in CLASSES]
    monkeypatch.setattr(devclips, "fixed_list", lambda: hard)
    monkeypatch.setattr(devclips, "whole_ladder", lambda clip: True)
    monkeypatch.setattr(devclips, "load_graded_pool", lambda: clips)
    return clips


def test_the_sample_is_half_fixed_half_drawn_and_covers_every_class(pool):
    sample = devclips.loop_sample(16, "2026-12-03", pool)
    halves = [c["half"] for c in sample]
    assert halves.count(devclips.FIXED) == 8 and halves.count(devclips.RANDOM) == 8
    assert {c["content_class"] for c in sample} == set(CLASSES)
    assert len({c["family"] for c in sample}) == len(sample)  # never the fixed half again
    assert [c["name"] for c in sample[:8]] == [f"{cls}_0_1" for cls in CLASSES]
    lines = devclips.describe_sample(sample)
    assert "class mix" in lines[0] and any("fixed half" in line for line in lines)


def test_the_drawn_half_rotates_daily_and_is_stratified(pool):
    today = devclips.loop_sample(16, "2026-12-03", pool)
    assert devclips.loop_sample(16, "2026-12-03", pool) == today
    assert devclips.loop_sample(16, "2026-12-04", pool) != today
    assert devclips.loop_sample(16, "2026-12-04", pool)[:8] == today[:8]  # the fixed half
    drawn = devclips.day_sample(24, "2026-12-03", pool)
    counts = {cls: sum(c["content_class"] == cls for c in drawn) for cls in CLASSES}
    assert counts["crowd"] > counts["texture"] and sum(counts.values()) == 24


def test_a_larger_loop_keeps_the_split_and_long_windows_take_long_clips(pool):
    sample = devclips.loop_sample(24, "2026-12-03", pool)
    assert [c["half"] for c in sample].count(devclips.FIXED) == 12
    long = devclips.loop_sample(8, "2026-12-03", pool, min_frames=900)
    assert len(long) == 8 and all(c["name"].endswith("_1") for c in long)


def test_a_sealed_clip_is_refused_wherever_it_comes_from():
    import json
    held = json.loads((devclips.CLIPSET_DIR / "fast-subset.json").read_text())
    name = next(iter(devclips.strings(held) - {""}))
    with pytest.raises(SystemExit, match="sealed"):
        devclips.check_unsealed([{"name": name, "family": "x"}])
    devclips.check_unsealed([{"name": "nanocodec-never-a-clip", "family": "x"}])


def test_the_graded_pool_leaves_out_test_and_adv12(tmp_path):
    """The real loader (nceval.pool) on a tiny clip tree: TEST and adv12 never enter."""
    import json
    from nceval import pool
    from nceval.config import Paths
    clips_dir = tmp_path / "clips"
    clips_dir.mkdir()
    entry = lambda name, split, source: {
        "name": name, "yuv": f"/{name}.yuv", "width": 64, "height": 32, "fps": 30,
        "frames": 300, "source_kbps": 2000, "content_class": "static", "split": split,
        "grade": "A", "source": source}
    (clips_dir / "main.json").write_text(json.dumps({"name": "main", "clips": [
        entry("ok", "train", "/s/ok"), entry("t", "test", "/s/t")]}))
    (clips_dir / "adv12.json").write_text(json.dumps({"name": "adv12", "clips": [
        entry("adv", "val", "/s/adv")]}))
    (clips_dir / "pool.json").write_text(json.dumps({"name": "pool", "clips": [
        entry("adv_copy", "train", "/s/adv")]}))
    paths = Paths(data_root=tmp_path, anchors=tmp_path, nanocodec_bin=tmp_path)
    assert [c.name for c in pool.load_pool(paths)] == ["ok"]


def test_the_checked_in_fixed_list_covers_every_class_in_its_first_half():
    first = devclips.fixed_list()[:devclips.LOOP_CLIPS // 2]
    assert len(first) == devclips.LOOP_CLIPS // 2 and all(e["why"] for e in first)
    devclips.check_unsealed([{"name": e["name"], "family": e["name"]} for e in first])


def test_the_drawn_half_never_runs_short_on_the_real_pool():
    """2026-12-03 review: a short clip took a family's quota and was then dropped (15 of 16)."""
    try:
        pool = devclips.load_graded_pool()
    except (OSError, SystemExit, KeyError):
        pytest.skip("no graded dev pool on this machine")
    if not pool:
        pytest.skip("no graded dev pool on this machine")
    for day in ("2026-12-01", "2026-12-02", "2026-12-03", "2026-12-04", "2026-12-05",
                "2026-12-06", "2026-12-07"):
        for n in (8, 16, 24):
            assert len(devclips.loop_sample(n, day, pool)) == n, (day, n)


def test_a_short_sample_is_an_error_not_a_shortfall(pool, monkeypatch):
    short = [SimpleNamespace(**{**vars(c), "frames": 100}) if c.name.startswith("pan_") else c
             for c in pool]
    sample = devclips.loop_sample(16, "2026-12-03", short)
    assert len(sample) == 16 and not any(c["content_class"] == "pan" for c in sample)
    with pytest.raises(SystemExit, match="usable families"):
        devclips.day_sample(len(CLASSES) * 20, "2026-12-03", short)
