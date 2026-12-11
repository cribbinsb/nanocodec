"""nceval.rate_warnings reads our encoder's rate-control warning lines."""
from nceval import rate_warnings

STDERR = """\
nanocodec: RATE CONTROL MISPREDICTION frame 8 role T0: predicted 18375 bits, coded 161752 bits (x8.80), buffer 0.27 -> 0.56
some other line
nanocodec: RATE CONTROL MISPREDICTION SUMMARY: count=3 worst=x8.80 coded_frames=[4,8,12]
"""


def test_scan_reads_the_summary():
    found = rate_warnings.scan(STDERR)
    assert found["mispredicted"] == 3
    assert found["worst"] == 8.8
    assert len(found["lines"]) == 1


def test_clean_stderr_is_none_and_banner_empty():
    assert rate_warnings.scan("nanocodec: done\n") is None
    assert rate_warnings.banner("run", {}) == ""


def test_banner_is_loud():
    text = rate_warnings.banner("run", {"a": rate_warnings.scan(STDERR)})
    assert "RATE CONTROL WARNINGS in 1 encode(s)" in text and text.startswith("!!!")
