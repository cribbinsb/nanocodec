"""The readers of our `--rate-log` (the gate's coded sizes, nceval.point.coded_format, and
nceval.ratelog's legacy columns) on both log forms: the legacy controller's and the trace log a plugged
controller (`rate.controller` other than legacy) writes.

Fixtures (`data/rate_logs/`), coded by `nanocodec encode` at `rate.controller=0`
(`legacy_*`) and `=4` (`trace_*`, DefaultController, which codes the same streams):
- `*_h264_loan.csv`: H.264, 96x64 noise, 15 fps, 120 kbit/s, keys every 30
  frames, 40 frames: the window ends 10 frames after a periodic key, loan unpaid;
- `*_av1_half_size.csv`: AV1, a 256x144 drifting gradient, 30 fps, 4 kbit/s, 90
  frames: adaptive resolution (an AV1 default) codes at 128x72 from frame 58.
"""

import csv
from pathlib import Path

import pytest

from nceval import ratelog
from nceval.point import coded_format
from nceval.yuv import SwitchedFormat, YuvFormat

DATA = Path(__file__).parent / "data" / "rate_logs"
#: The loan the legacy controller reports after frame 39 of the H.264 fixture.
H264_FINAL_LOAN_BITS = 29968


def rewrite(source: Path, target: Path, column: str, value: str | None) -> Path:
    """`source` with `column` set to `value` in every row, or dropped (None)."""
    with source.open(newline="") as log:
        reader = csv.DictReader(log)
        fields = [f for f in reader.fieldnames if value is not None or f != column]
        rows = list(reader)
    with target.open("w", newline="") as out:
        writer = csv.DictWriter(out, fields, extrasaction="ignore")
        writer.writeheader()
        for row in rows:
            if value is not None:
                row[column] = value
            writer.writerow(row)
    return target


def test_adaptive_resolution_sizes_are_read_from_either_log_form():
    full = YuvFormat(256, 144)
    expected = SwitchedFormat(full, ((58, YuvFormat(128, 72)),))
    assert coded_format(DATA / "legacy_av1_half_size.csv", full) == expected
    assert coded_format(DATA / "trace_av1_half_size.csv", full) == expected


def test_coded_sizes_are_in_display_order(tmp_path):
    # A pair across the switch: picture 2, coded first, has the old size.
    log = tmp_path / "pairs.csv"
    log.write_text("type,picture_ids,width,height\n"
                   "Key,0,256,144\n"
                   "Inter,2<0,256,144\n"
                   "Inter,1<0&2,128,72\n"
                   "Held,,128,72\n"
                   "Inter,4<2,128,72\n"
                   "Inter,3<2&4,128,72\n")
    full, half = YuvFormat(256, 144), YuvFormat(128, 72)
    assert coded_format(log, full) == SwitchedFormat(full, ((1, half), (2, full), (3, half)))


def test_every_trace_line_has_the_header_s_columns():
    # A value with a bare comma would shift every column after it.
    for name in ("trace_h264_loan.csv", "trace_av1_half_size.csv"):
        with (DATA / name).open(newline="") as log:
            lines = list(csv.reader(log))
        assert {len(line) for line in lines} == {len(lines[0])}, name


#: Columns nceval.ratelog reads that the two forms of the H.264 fixture do not share:
#: the wall time, and the spatial hint, which the legacy controller measures on
#: inter frames only while a rate log is requested (`Encoder::set_rate_trace`), a
#: request the port does not get (its state reports 0 there).
ORACLE_UNSHARED = ("encode_us", "spatial_hint")


def test_ratelog_reads_a_trace_log_as_the_legacy_log():
    legacy = ratelog.read_log(DATA / "legacy_h264_loan.csv")
    traced = ratelog.read_log(DATA / "trace_h264_loan.csv")
    assert len(legacy) == len(traced)
    for old, new in zip(ratelog.coded(legacy), ratelog.coded(traced)):
        for column in ratelog.READ_COLUMNS:
            if column in ORACLE_UNSHARED:
                continue
            try:
                assert abs(float(old[column]) - float(new[column])) <= 1e-3 * max(
                    1.0, abs(float(old[column]))), column
            except ValueError:
                assert old[column] == new[column], column


def test_ratelog_names_what_a_trace_log_lacks(tmp_path):
    trace = DATA / "trace_h264_loan.csv"
    older = rewrite(trace, tmp_path / "older.csv", "buffer_overflows", None)
    with pytest.raises(RuntimeError, match="buffer_overflows"):
        ratelog.read_log(older)
