"""The structure inputs collector (tools/dev/structure_twins.py `decision_rows`): the logged
decision picture is the authority, so `--every` keeps decisions a coded repeat moved off the
four-picture grid (second review 2026-12-09, finding 2)."""
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "tools" / "dev"))
import structure_twins  # noqa: E402


def log(*pictures: float) -> list[dict]:
    return [{"controller_state": f"sf_picture={p};sf_held=0.5;budget_bits=1"} for p in pictures]


def test_every_logged_decision_is_kept_once_off_grid_included():
    rows = structure_twins.decision_rows(log(-1, 4, 4, 8, 12, 12, 14, 18, float("inf")), [],
                                         every=True)
    assert sorted(rows) == [4, 8, 12, 14, 18]
    assert rows[14] == {"t": 14, "boundary": 1, "sf_picture": 14.0, "sf_held": 0.5}


def test_starts_alone_take_only_their_pictures():
    assert sorted(structure_twins.decision_rows(log(4, 8, 14), [8, 14])) == [8, 14]
