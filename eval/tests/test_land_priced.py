"""tools/dev/land_priced.py: preset and default changes need a Priced: or Exact: line."""
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "tools" / "dev"))
import land_priced  # noqa: E402


def test_default_lines_are_recognised():
    assert land_priced.DEFAULT_ENTRY.match('+        ("rate.aq_strength", 0.25),')
    assert land_priced.REGISTERED_DEFAULT.match("+        split_override: 1.0, [0.0, 1.0],")
    assert not land_priced.REGISTERED_DEFAULT.match("+    let split_override = 1.0;")


def test_a_verdict_line_needs_content():
    assert land_priced.has_verdict("subject\n\nPriced: work/cpu-ab/run-x/summary.json\n")
    assert land_priced.has_verdict("Exact: preset_identity 135/135 identical")
    assert not land_priced.has_verdict("subject\n\nPriced:\n")
    assert not land_priced.has_verdict("subject\n\nL1 J -0.5 %, CPU not charged\n")
