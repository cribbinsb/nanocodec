#!/usr/bin/env python3
"""One history day's points as a run of our own encoder's build, for the main results pages.

    python3 tools/bench/day_view.py RUN DAY OUT [RUN ...]

A history run codes our families as `nanocodec-<codec>@<preset>~<day>` with the day's binary
`nanocodec-<commit>` (procedure section 14). The main pages read a dataset report whose own
families are `nanocodec-<codec>@<preset>` (preview.py: "~" separates a tune), so a day chosen
to stand for our encoder on the main pages is materialised here as a run of its own: the day's
jobs, encode and score records with the day suffix taken off the family and id, and its binary
recorded under our encoder's name (`nanocodec`, the same SHA-256, so its anchor store's
BUILD.json still names the commit, V25). Nothing is coded, decoded or scored again: every record
keeps its stream hash, times and scores (V23). The timing references and canaries (`check-*`)
are copied unchanged, so V6 reads the same boxes. Read it in a mixed report (report.py --parts)
as the part of our families beside the reused competitor runs.

Several RUNs (a run and its fill) go into one OUT; the series is taken from each run's name
(`...-<series>`).
"""

from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path

OURS = "nanocodec"
OWN_PREFIX = OURS + "-"


def day_family(family: str, day: str) -> str | None:
    """The family without the day's suffix, or None for a family of another day or encoder."""
    suffix = "~" + day
    if family.startswith(OWN_PREFIX) and family.endswith(suffix):
        return family.removesuffix(suffix)
    return None


def rename_id(job_id: str, day: str) -> str | None:
    """A point id `[prefix|]family|clip|point` with the day taken off its family; None when the id
    is not one of the day's points. Timing references (`check-*|family|...`) keep their id."""
    parts = job_id.split("|")
    for i, part in enumerate(parts):
        family = day_family(part, day)
        if family is not None:
            return "|".join(parts[:i] + [family] + parts[i + 1:])
    return None


def records(path: Path, day: str) -> list[str]:
    """The lines of a records file a view keeps: the day's points renamed, and every record that
    is no point of ours (box information, timing references, canaries)."""
    out = []
    for line in path.read_text().splitlines():
        if not line.strip():
            continue
        rec = json.loads(line)
        if "id" not in rec:
            out.append(line)
            continue
        new_id = rename_id(rec["id"], day)
        if new_id is not None:
            rec["id"] = new_id
            if "family" in rec:
                rec["family"] = day_family(rec["family"], day) or rec["family"]
            out.append(json.dumps(rec))
        elif not rec.get("family", "").startswith(OWN_PREFIX) or rec["id"].startswith("check-"):
            out.append(line)
    return out


def view(runs: list[Path], day: str, out: Path) -> None:
    if out.exists():
        raise SystemExit(f"refused: {out} exists")
    jobs, binary, manifest = [], None, None
    for run in runs:
        m = json.loads((run / "manifest.json").read_text())
        for job in json.loads((run / "jobs.json").read_text()):
            family = day_family(job["family"], day)
            if family is None:
                continue
            name = Path(job["argv"][0].replace("{BIN}/", "")).name
            if binary not in (None, name):
                raise SystemExit(f"refused: the day's jobs run two binaries ({binary}, {name})")
            binary = name
            jobs.append({**job, "family": family, "id": rename_id(job["id"], day),
                         "argv": ["{BIN}/" + OURS, *job["argv"][1:]]})
        if manifest is None:
            manifest = m
        elif m["binaries"].get(binary) != manifest["binaries"].get(binary):
            raise SystemExit(f"refused: {binary} differs between the runs")
    if not jobs:
        raise SystemExit(f"refused: no family of day {day} in {', '.join(map(str, runs))}")
    digest = manifest["binaries"][binary]
    manifest["binaries"] = {n: d for n, d in manifest["binaries"].items()
                            if not n.startswith(OWN_PREFIX) and n != OURS}
    manifest["binaries"][OURS] = digest
    manifest["day_view"] = {"day": day, "binary": binary, "runs": [r.name for r in runs]}
    out.mkdir(parents=True)
    (out / "jobs.json").write_text(json.dumps(jobs))
    (out / "manifest.json").write_text(json.dumps(manifest, indent=1))
    for run in runs:
        series = run.name.rsplit("-", 1)[1]
        src, dst = run / "series" / series, out / "series" / series
        dst.mkdir(parents=True, exist_ok=True)
        for name in ("encodes.jsonl", "scores.jsonl"):
            if (src / name).exists():
                with open(dst / name, "a") as fh:
                    fh.write("".join(line + "\n" for line in records(src / name, day)))
        for box in sorted(src.glob("box*/encodes.jsonl")):
            (dst / box.parent.name).mkdir(exist_ok=True)
            (dst / box.parent.name / "encodes.jsonl").write_text(
                "".join(line + "\n" for line in records(box, day)))
    print(f"{out}: {len(jobs)} jobs of {day} ({binary}, {digest[:12]}) as {OURS}")


def main(argv: list[str] | None = None) -> None:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("run", type=Path)
    ap.add_argument("day")
    ap.add_argument("out", type=Path)
    ap.add_argument("more", type=Path, nargs="*", help="further runs of the same day (fills)")
    a = ap.parse_args(argv)
    view([a.run, *a.more], a.day, a.out)


if __name__ == "__main__":
    sys.exit(main())
