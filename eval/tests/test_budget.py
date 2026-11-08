"""Wall-time budget: estimates, refusal with cuts, logged override."""
import sys
from pathlib import Path

import pytest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from nceval import budget


def test_cost_scales_with_pixels_and_frames_and_rescoring_is_cheaper():
    full = budget.point_cpu_seconds(1280, 720, 150)
    assert budget.point_cpu_seconds(1280, 720, 300) == pytest.approx(2 * full)
    assert budget.point_cpu_seconds(1280, 720, 150, rescore=True) < full


def test_over_budget_is_refused_with_cuts_unless_forced(tmp_path, monkeypatch, capsys):
    monkeypatch.setenv("NC_DATA_ROOT", str(tmp_path))
    monkeypatch.setattr(budget, "available_slots", lambda: 4)
    assert budget.check("small", 60 * 4 * 5, "cut", False) == pytest.approx(5)
    with pytest.raises(budget.OverBudget, match="estimated at 40 min.*Cut it: fewer clips"):
        budget.check("big", 60 * 4 * 40, "fewer clips", False)
    assert budget.check("big", 60 * 4 * 40, "fewer clips", True) == pytest.approx(40)
    assert "big: 40 min forced" in (tmp_path / "run" / "over-budget.log").read_text()
