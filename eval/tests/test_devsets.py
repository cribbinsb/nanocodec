"""The representative dev sets' draw and monitor (nceval.devsets)."""

from nceval import devsets


def pool():
    out = []
    for dataset, strata, per in (("ours", ("drone", "crowd", "static"), 10),
                                 ("vc1k", ("slow/good/indoor", "fast/good/outdoor"), 15),
                                 ("aomctc", ("A1", "E"), 5)):
        for s in strata:
            out += [{"name": f"{dataset}-{s}-{i}", "dataset": dataset, "stratum": s}
                    for i in range(per)]
    return out


def test_draw_follows_the_rated_mix_and_spreads_strata():
    drawn = devsets.draw(23, "2026-12-05", pool=pool())
    by = {}
    for e in drawn:
        by.setdefault(e["dataset"], []).append(e)
    # 97 : 100 : 34 of 23 -> 10 : 10 : 3
    assert {d: len(v) for d, v in by.items()} == {"ours": 10, "vc1k": 10, "aomctc": 3}
    assert len({e["stratum"] for e in by["ours"]}) == 3
    assert len({e["name"] for e in drawn}) == 23


def test_draw_is_seeded_and_rotates():
    a = devsets.draw(12, "2026-12-05", pool=pool())
    assert a == devsets.draw(12, "2026-12-05", pool=pool())
    assert a != devsets.draw(12, "2026-12-06", pool=pool())


def test_representativeness_flags_divergence():
    # 2026-12-05, chunk 1 at H.264 medium (dJ on both sides): overlapping intervals, 2 standard
    # errors apart
    assert "DIVERGENT" in devsets.representativeness((-1.13, -2.12, -0.37, 38),
                                                     (1.72, -0.64, 4.54, 30))
    assert "WATCH" in devsets.representativeness((-0.27, -0.75, 0.20, 171), (1.72, -0.64, 4.54, 30))
    assert "consistent" in devsets.representativeness((1.2, 0.1, 2.3, 50), (1.7, 0.2, 3.1, 30))


def test_monitor_compares_quality_only():
    # a CPU-only change: the score moves, dJ does not; the monitor reads dJ
    rows = [{"codec": "h264", "rung": "medium", "dj_pct": 0.0, "score": 5.0, "clip": f"c{i}"}
            for i in range(20)]
    mean, low, high, n = devsets.dev_verdict({"rows": rows}, "h264@medium")
    assert (mean, low, high, n) == (0.0, 0.0, 0.0, 20)
    history = {"families": {"nanocodec-h264@medium": {
        "paired_mean": [0.1, -0.5, 0.7],
        "clips": {"a": {"paired": 0.2}, "b": {"paired": 0.0}, "c": {}}}}}
    assert devsets.history_verdict(history, "nanocodec-h264@medium") == (0.1, -0.5, 0.7, 2)
    assert "consistent" in devsets.representativeness(
        (mean, low, high, n), devsets.history_verdict(history, "nanocodec-h264@medium"))


def test_monitor_without_data_is_incomplete_not_consistent():
    nothing = devsets.dev_verdict({"rows": []}, "h264@medium")
    assert "INCOMPLETE" in devsets.representativeness(nothing, (1.7, -0.6, 4.5, 22))
    assert "INCOMPLETE" in devsets.representativeness((0.5, 0.1, 0.9, 20), (1.7, -0.6, 4.5, 0))
