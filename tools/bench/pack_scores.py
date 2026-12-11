#!/usr/bin/env python3
"""Rewrite stored score records with their per-frame metrics packed (nceval.perframe), in place,
each file checked before it replaces the original (owner, 2026-12-10: 32 GB of score records,
nine tenths of it per-frame values as decimal text).

    python3 tools/bench/pack_scores.py [--bench DIR] [--dry-run]

For every score file the score index covers (localscore.score_files): each record whose
per-frame metrics have a packed form is rewritten with them packed. A record without its
windows' means (`window_pooled`, scored before score.py stored them) gets them first, from
its full-precision values and its run's job, so the reports read the same means as before.
The check, per record, before the file is replaced: every other field unchanged, and the
unpacked values within the packed precision of the originals. A file written to while it is
packed (a running pass) is left as it is and named; run again later for it. Prints the bytes
before and after.
"""

from __future__ import annotations

import argparse
import json
import multiprocessing
import os
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
sys.path.insert(0, str(HERE.parents[1] / "eval"))
import localscore  # noqa: E402
import score  # noqa: E402
from nceval import perframe  # noqa: E402

#: The largest difference a packed value may show from its original: half a hundredth, with a
#: little room for the original's own binary rounding; MS-SSIM's float32 keeps 1e-7.
PACKED_TOLERANCE = {**{m: 0.5 / perframe.SCALE + 1e-9 for m in perframe.HUNDREDTHS},
                    "ms_ssim": 1e-7}


#: Files packed at once: the shared machine's limit for one agent's job (CLAUDE.md "Load").
WORKERS = 8


def run_jobs(path: Path) -> dict[str, dict]:
    """The jobs of the run a score file belongs to (the nearest jobs.json above it)."""
    for parent in path.parents:
        if (parent / "jobs.json").exists():
            return {j["id"]: j for j in json.loads((parent / "jobs.json").read_text())}
    return {}


def check(old: dict, new: dict) -> None:
    """Raises when `new` is not `old` packed (and its windows' means added)."""
    for key in set(old) | set(new):
        if key in ("per_frame", "window_pooled"):
            continue
        if old.get(key) != new.get(key):
            raise ValueError(f"{old.get('id')}: field {key} changed")
    if "window_pooled" in old and old["window_pooled"] != new.get("window_pooled"):
        raise ValueError(f"{old.get('id')}: window means changed")
    before, after = perframe.frames(old), perframe.frames(new)
    if set(before) != set(after):
        raise ValueError(f"{old.get('id')}: metrics changed")
    for metric, values in before.items():
        if len(values) != len(after[metric]):
            raise ValueError(f"{old.get('id')}: {metric} frame count changed")
        for a, b in zip(values, after[metric]):
            if (a is None) != (b is None) or (a is not None and
                                              abs(a - b) > PACKED_TOLERANCE.get(metric, 0.0)):
                raise ValueError(f"{old.get('id')}: {metric} {a} -> {b}")


def pack_record(record: dict, jobs: dict[str, dict]) -> dict:
    value = record.get("per_frame")
    if not value or isinstance(value, str):
        return record
    if "window_pooled" not in record and record.get("id") in jobs and record.get("frame_bytes"):
        record = {**record, "window_pooled": score.window_pooled(record, jobs[record["id"]])}
    return perframe.packed(record)


def pack_file(path: Path, dry_run: bool) -> tuple[int, int, str | None]:
    """(bytes before, bytes after, why it was left) for one score file."""
    before = path.stat()
    jobs, out, changed = run_jobs(path), [], False
    with path.open("rb") as f:
        for raw in f:
            if b'"per_frame": {' not in raw:
                out.append(raw)
                continue
            old = json.loads(raw)
            new = pack_record(old, jobs)
            if new is old:
                out.append(raw)
                continue
            check(old, new)
            out.append((json.dumps(new) + "\n").encode())
            changed = True
    size = sum(len(line) for line in out)
    if not changed or dry_run:
        return before.st_size, size, None
    tmp = path.with_name(path.name + ".packing")
    tmp.write_bytes(b"".join(out))
    now = path.stat()
    if (now.st_size, now.st_mtime_ns) != (before.st_size, before.st_mtime_ns):
        tmp.unlink()
        return before.st_size, before.st_size, "written to while packed"
    os.replace(tmp, path)
    return before.st_size, size, None


def main() -> None:
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("--bench", type=Path, default=Path.home() / "nanocodec-data" / "bench")
    ap.add_argument("--dry-run", action="store_true")
    ap.add_argument("--workers", type=int, default=WORKERS)
    a = ap.parse_args()
    total_before = total_after = 0
    left = []
    paths = sorted(localscore.score_files(a.bench), key=lambda p: -p.stat().st_size)
    with multiprocessing.Pool(a.workers) as pool:
        results = pool.starmap(pack_file, [(p, a.dry_run) for p in paths], chunksize=1)
    for path, (b, after, why) in zip(paths, results):
        total_before, total_after = total_before + b, total_after + after
        if why:
            left.append(f"{path}: {why}")
    print(f"score records: {total_before / 1e9:.2f} GB -> {total_after / 1e9:.2f} GB"
          + (" (dry run)" if a.dry_run else ""))
    for line in left:
        print(f"left: {line}")


if __name__ == "__main__":
    main()
