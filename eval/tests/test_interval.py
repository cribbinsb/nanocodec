"""nceval.interval: the level decisions, identical streams included."""

from nceval import interval


def test_identical_streams_are_neutral_at_l3_and_continue_before():
    # Identical points: J deltas 0 up to summation rounding (an L1 of 2026-11-22).
    rounding = {"mean": 8.1e-15, "lo": 4.6e-16, "hi": 1.5e-14}
    assert interval.decide(rounding, final=True) == interval.NEUTRAL
    assert interval.decide(rounding, final=False) == interval.CONTINUE


def test_a_tiny_real_change_is_not_identical():
    small = {"mean": 0.01, "lo": -0.02, "hi": 0.04}
    assert not interval.identical(small)
    assert interval.decide(small, final=True) == interval.AMBIGUOUS
    assert interval.decide({"mean": -0.4, "lo": -0.6, "hi": -0.2}, final=True) == interval.BETTER


def test_an_interval_that_crosses_zero_is_not_better_at_l3():
    # AV1 faster zero_gate_cell 32 (train 2026-11-23): J -0.08 % [-0.28, +0.12]
    # was labelled BETTER under the old +0.3 % upper bound.
    straddling = {"mean": -0.08, "lo": -0.28, "hi": 0.12}
    assert interval.decide(straddling, final=True) == interval.AMBIGUOUS
    touching = {"mean": -0.2, "lo": -0.4, "hi": 0.0}
    assert interval.decide(touching, final=True) == interval.AMBIGUOUS
    below = {"mean": -0.08, "lo": -0.15, "hi": -0.01}
    assert interval.decide(below, final=True) == interval.BETTER


def test_a_missing_cpu_charge_is_unpriced_not_zero():
    rows = {f"c{i}": {"class": "static", "bd_j": -1.0 - i / 10} for i in range(6)}
    unpriced = interval.interval(rows, None, 0.4)
    assert not unpriced["priced"] and "UNPRICED" in interval.describe(unpriced)
    # a confident quality gain without its CPU is never adopted or continued
    assert interval.decide(unpriced, final=True) == interval.QUALITY_ONLY
    assert interval.decide(unpriced, final=False) == interval.QUALITY_ONLY
    priced = interval.interval(rows, 1.0, 0.4)
    assert priced["priced"] and interval.decide(priced, final=True) == interval.BETTER
    # k = 0 has nothing to charge, so quality alone is the whole verdict
    assert interval.interval(rows, None, 0.0)["priced"]


def test_an_unpriced_screen_still_stops_when_worse():
    rows = {f"c{i}": {"class": "static", "bd_j": 3.0 + i / 10} for i in range(6)}
    assert interval.decide(interval.interval(rows, None, 0.4), final=True) == interval.WORSE


def test_the_ledger_refuses_rows_without_a_cost_or_a_reason(tmp_path, monkeypatch):
    from nceval import levers
    monkeypatch.setenv("NC_LEVERS_SPOOL", str(tmp_path / "levers.jsonl"))
    row = lambda **kw: levers.make_row(codec="av1", base="medium", rate="cbr", level="L1",
                                       overrides={"a.b": 1.0}, j=-0.5, **kw)
    levers.record([row(), row(x86_pct=1.2, x86_how="decision CPU", change="priced"),
                   row(x86_how="exact: streams identical", change="exact"),
                   row(x86_how=levers.CPU_MISSING, change="missing")], "test")
    kept = levers.read_rows(tmp_path / "levers.jsonl")
    assert sorted(r.get("change") for r in kept) == ["exact", "priced"]
    assert len(levers.read_rows(levers.unpriced_path())) == 2
