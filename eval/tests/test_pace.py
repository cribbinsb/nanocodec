"""nceval.pace: the loop tools' end-of-run line against the pace budgets."""

from nceval import pace


def test_within_budget():
    assert pace.report("t", 100, "first answer", {"run": 90}).endswith(": within")


def test_over_budget_names_the_largest_component():
    line = pace.report("t", 400, "first answer", {"queue": 300, "run": 90})
    assert "OVER, mostly queue (300 s)" in line and "budget 120 s" in line
