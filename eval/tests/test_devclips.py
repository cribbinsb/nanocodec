"""nceval.devclips: the dev tools' clips. Every clip is a representative dev set's (owner,
2026-12-10): the draws follow the benchmark's clip mix, the fast loop's sample is half the fixed
hard list and half the day's draw, rotates daily, and nothing outside the dev sets is admitted."""
from types import SimpleNamespace

import pytest

from nceval import devclips, devsets

#: Families per draw group of a fake dev set (enough of each for any test draw).
GROUPS = {"crowd": 12, "static": 12, "bodycam": 12, "lowlight": 12, "texture": 12, "drone": 12,
          "videocall": 12, "pan": 2, "vc1k": 70, "aomctc": 20}
#: The tolerance a draw's group share keeps to the benchmark's (share points): largest
#: remainder rounding of 48 clips moves a share by at most 1/48 (~2 points).
MIX_TOLERANCE = 0.025


def fake_set() -> list:
    """Two clips per family (a long and a short one), families per group of GROUPS."""
    out = []
    for group, families in GROUPS.items():
        dataset = group if group in ("vc1k", "aomctc") else "ours"
        cls = {"vc1k": "videocall", "aomctc": "ctc_A1"}.get(group, group)
        out += [SimpleNamespace(name=f"{group}_{f}_{m}", family=f"{group}-{f}", content_class=cls,
                                dataset=dataset, width=1280, height=720, fps=30.0,
                                source_kbps=9000.0, frames=900 if m else 150, grade=None)
                for f in range(families) for m in range(2)]
    return out


@pytest.fixture
def dev_set(monkeypatch):
    clips = fake_set()
    hard = [{"name": f"{g}_0_1", "why": "hard"} for g in GROUPS]
    hard += [{"name": f"{g}_1_0", "why": "hard too"} for g in GROUPS]
    monkeypatch.setattr(devclips, "fixed_list", lambda: hard)
    monkeypatch.setattr(devclips, "enough_rungs", lambda clip: True)
    monkeypatch.setattr(devclips, "load_dev_set", lambda which=None: clips)
    monkeypatch.setattr(devsets, "admitted", lambda which=None: frozenset(c.name for c in clips))
    return clips


def group_shares(entries: list[dict]) -> dict[str, float]:
    counts: dict[str, int] = {}
    for e in entries:
        g = devsets.group(e["dataset"], e["content_class"])
        counts[g] = counts.get(g, 0) + 1
    return {g: counts.get(g, 0) / len(entries) for g in devsets.BENCHMARK_GROUPS}


def benchmark_shares() -> dict[str, float]:
    total = sum(devsets.BENCHMARK_GROUPS.values())
    return {g: w / total for g, w in devsets.BENCHMARK_GROUPS.items()}


def test_the_draws_class_mix_is_the_benchmarks(dev_set):
    """Owner, 2026-12-10: quotas come from the benchmark's clip mix, never the set's own."""
    want = benchmark_shares()
    for day in ("2026-12-10", "2026-12-11", "2026-12-12"):
        drawn = devclips.day_sample(48, day, dev_set)
        got = group_shares(drawn)
        assert all(abs(got[g] - want[g]) <= MIX_TOLERANCE for g in want), (day, got)
        assert len({c["family"] for c in drawn}) == 48


def test_the_whole_loop_sample_follows_the_benchmark_mix(dev_set):
    """The random half makes up what the fixed half leaves short of the mix."""
    sample = devclips.loop_sample(48, "2026-12-10", dev_set)
    got, want = group_shares(sample), benchmark_shares()
    assert all(abs(got[g] - want[g]) <= 2 * MIX_TOLERANCE for g in want), got


def test_the_sample_is_half_fixed_half_drawn(dev_set):
    sample = devclips.loop_sample(16, "2026-12-03", dev_set)
    halves = [c["half"] for c in sample]
    assert halves.count(devclips.FIXED) == 8 and halves.count(devclips.RANDOM) == 8
    assert len({c["family"] for c in sample}) == len(sample)  # never the fixed half again
    assert [c["name"] for c in sample[:8]] == [f"{g}_0_1" for g in list(GROUPS)[:8]]
    lines = devclips.describe_sample(sample)
    assert "class mix" in lines[0] and any("fixed half" in line for line in lines)


def test_the_drawn_half_rotates_daily(dev_set):
    today = devclips.loop_sample(16, "2026-12-03", dev_set)
    assert devclips.loop_sample(16, "2026-12-03", dev_set) == today
    assert devclips.loop_sample(16, "2026-12-04", dev_set) != today
    assert devclips.loop_sample(16, "2026-12-04", dev_set)[:8] == today[:8]  # the fixed half


def test_long_windows_take_long_clips_and_short_clips_are_coded_whole(dev_set):
    long = devclips.loop_sample(8, "2026-12-03", dev_set, min_frames=900)
    assert len(long) == 8 and all(c["name"].endswith("_1") for c in long)
    ctc = SimpleNamespace(name="ctc", frames=130)
    assert devclips.coded_frames(ctc, {}) == 130
    assert devclips.coded_frames(SimpleNamespace(name="x", frames=613), {}) == devclips.LONG
    assert devclips.coded_frames(SimpleNamespace(name="x", frames=300), {}) == devclips.SHORT


def test_a_short_sample_is_an_error_not_a_shortfall(dev_set):
    with pytest.raises(SystemExit, match="usable families"):
        devclips.day_sample(sum(GROUPS.values()) + 1, "2026-12-03", dev_set)


def test_two_rungs_under_the_cap_are_enough_as_in_the_benchmark():
    """The benchmark keeps a clip with bdj.MIN_POINTS points under the 50 % cap."""
    clip = SimpleNamespace(width=1280, height=720, fps=30.0, source_kbps=0.0)
    assert not devclips.enough_rungs(clip)
    rungs = sorted(devclips.rate_ladder.LADDER_720P30_KBPS)
    clip.source_kbps = 2 * rungs[devclips.bdj.MIN_POINTS - 1] + 1  # the lowest two allowed
    assert devclips.enough_rungs(clip)


def test_only_dev_set_clips_are_admitted(monkeypatch):
    monkeypatch.setattr(devsets, "admitted", lambda which=None: frozenset({"twin"}))
    devclips.check_unsealed([{"name": "twin", "family": "x"},
                             {"name": "twin-w600", "source": "twin", "family": "x"}])
    with pytest.raises(SystemExit, match="not dev-set clips"):
        devclips.check_unsealed([{"name": "pool_waterfall", "family": "x"}])


def test_the_checked_in_fixed_list_is_dev_a_and_covers_the_disagreeing_classes():
    """The fixed half (owner, 2026-12-10): UCF static CCTV, wm_city, wm_night fireworks, drone,
    the orchestra, epic kitchens, a vcd2 call and a VC-1K dark call, all dev-A clips."""
    first = [e["name"] for e in devclips.fixed_list()[:devclips.LOOP_CLIPS // 2]]
    assert len(first) == devclips.LOOP_CLIPS // 2 and all(e["why"] for e in devclips.fixed_list())
    for marker in ("ucf_crimes", "wm_city", "wm_night_shanghai_bund_fireworks", "wm_drone",
                   "symphony_orche", "epic_kitchens", "vcd2", "darklight"):
        assert any(marker in n for n in first), marker
    try:
        active = devsets.admitted(devsets.ACTIVE)
    except (OSError, SystemExit, KeyError):
        pytest.skip("the dev sets are not built on this machine")
    assert not [e["name"] for e in devclips.fixed_list() if e["name"] not in active]


def test_the_real_dev_set_draws_full_samples_in_the_benchmark_mix():
    """On the built dev-A: every day's loop has its size, and a 48-clip draw keeps the mix."""
    try:
        clips = devclips.load_dev_set()
    except (OSError, SystemExit, KeyError):
        pytest.skip("the dev sets are not built on this machine")
    for day in ("2026-12-10", "2026-12-11", "2026-12-12", "2026-12-13"):
        for n in (8, 16, 24):
            assert len(devclips.loop_sample(n, day, clips)) == n, (day, n)
        got, want = group_shares(devclips.day_sample(48, day, clips)), benchmark_shares()
        assert all(abs(got[g] - want[g]) <= MIX_TOLERANCE for g in want), (day, got)
