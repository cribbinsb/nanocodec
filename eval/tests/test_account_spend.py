"""The account's one stop line (tools/dev/account_spend.py): read live from its file, booked
spend from the ledger, and a launch refused when its worst case would pass the line."""
import json
import os
import sys
from pathlib import Path

import pytest

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "tools" / "dev"))
import account_spend  # noqa: E402


@pytest.fixture
def account(tmp_path, monkeypatch):
    stop = tmp_path / "account_stop.toml"
    stop.write_text("# owner, date: words\nstop_usd = 100.0\n")
    ledger = tmp_path / "ledger.md"
    ledger.write_text("| row |\n\n**Spent so far: $90.00 of $50.00.**\n")
    monkeypatch.setattr(account_spend, "STOP_FILE", stop)
    monkeypatch.setattr(account_spend, "LEDGER", ledger)
    monkeypatch.setattr(account_spend, "COMMITMENTS", tmp_path / "commitments")
    return stop


def test_the_checked_in_line_parses():
    assert account_spend.stop_usd() > 0


def test_a_raise_is_read_at_the_next_launch(account):
    """A running driver sees a raise (2026-11-29: one held the old line until restarted)."""
    assert account_spend.stop_usd() == 100.0
    account.write_text("stop_usd = 120.0\n")
    assert account_spend.stop_usd() == 120.0


def test_the_ledger_total_is_spent_and_its_own_figure_is_not_the_line(account):
    assert account_spend.spent_usd() == 90.0


def test_a_launch_past_the_line_is_refused(account):
    account_spend.check_stop_line(9.0, "a box")
    with pytest.raises(account_spend.StopLineReached, match="stop line"):
        account_spend.check_stop_line(11.0, "a box")


def test_other_processes_fleets_count_and_this_ones_do_not(account, tmp_path):
    """A fleet already counts its own boxes before it opens a session for one."""
    held = tmp_path / "commitments"
    held.mkdir()
    (held / "mine.json").write_text(json.dumps({"pid": os.getpid(), "usd": 5.0}))
    account_spend.check_stop_line(9.0, "a box")
    (held / "other.json").write_text(json.dumps({"pid": os.getppid(), "usd": 5.0}))
    with pytest.raises(account_spend.StopLineReached):
        account_spend.check_stop_line(9.0, "a box")
