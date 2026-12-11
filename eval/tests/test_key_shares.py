"""The key shares every acceptance screen measures (nceval.key_shares)."""
import sys
from pathlib import Path

import pytest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from nceval import key_shares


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


