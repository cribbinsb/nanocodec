#!/usr/bin/env python3
"""Adds each window's pooled metrics (`window_pooled`) to score records made before score.py
stored them, so that report.py never parses their per-frame arrays.

    python3 tools/bench/backfill_window_means.py RUN_DIR [RUN_DIR ...]

For every series of each run, every record of `scores.jsonl` that has per-frame scores and no
`window_pooled` gets the field, computed by score.py's own `window_pooled` from the run's job,
appended at the end of its line. Nothing else changes: before the file is replaced (written
beside it, then renamed), every new line is checked to be its old line with only the field
inserted, byte for byte, and to parse to the old record plus the field. A file that changed
while it was read is left as it was (a scorer appending to it); run it again later.
"""

from __future__ import annotations

import argparse
import json
import os
import sys
from pathlib import Path

import orjson

HERE = Path(__file__).resolve().parent
sys.path[:0] = [str(HERE), str(HERE.parents[1] / "eval")]
import score  # noqa: E402

RECORD_END = b"}\n"
FIELD = b', "window_pooled": '


def with_field(line: bytes, jobs: dict[str, dict]) -> bytes:
    """The line with the record's window means appended, or the line itself when it needs
    none (no per-frame scores, already has them, no job, or not a whole record)."""
    if b'"per_frame"' not in line or b'"window_pooled"' in line or not line.endswith(RECORD_END):
        return line
    record = orjson.loads(line)
    job = jobs.get(record.get("id"))
    if job is None or not record.get("per_frame"):
        return line
    field = score.window_pooled(record, job)
    new = line[:-len(RECORD_END)] + FIELD + json.dumps(field).encode() + RECORD_END
    # the check: the old bytes are all kept, and the record is the old one plus the field
    if new[:len(line) - len(RECORD_END)] != line[:-len(RECORD_END)] \
            or orjson.loads(new) != {**record, "window_pooled": field}:
        raise SystemExit(f"refused: {record['id']}: the rewritten line is not the old one plus "
                         "the field")
    return new


def backfill(scores: Path, jobs: dict[str, dict]) -> tuple[int, int]:
    """Rewrites one scores.jsonl; returns (records changed, lines)."""
    before = scores.stat()
    tmp = scores.with_name(scores.name + ".window-means.tmp")
    changed = lines = 0
    with scores.open("rb") as src, tmp.open("wb") as out:
        for line in src:
            new = with_field(line, jobs)
            changed += new is not line
            lines += 1
            out.write(new)
    after = scores.stat()
    if (after.st_size, after.st_mtime_ns) != (before.st_size, before.st_mtime_ns):
        tmp.unlink()
        raise SystemExit(f"refused: {scores} changed while it was read; nothing replaced")
    if changed:
        os.replace(tmp, scores)
    else:
        tmp.unlink()
    return changed, lines


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("runs", type=Path, nargs="+")
    for run in ap.parse_args().runs:
        jobs = {j["id"]: j for j in json.loads((run / "jobs.json").read_text())}
        for scores in sorted((run / "series").glob("*/scores.jsonl")):
            changed, lines = backfill(scores, jobs)
            print(f"{scores}: {changed} of {lines} records given their window means")
    return 0


if __name__ == "__main__":
    sys.exit(main())
