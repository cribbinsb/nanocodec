"""`python3 -m nceval sanity`: measure what is missing, run the checks, write the report."""

from __future__ import annotations

import argparse
from pathlib import Path

from ..config import load_paths
from ..results import ResultsDb
from .config import load_config
from .measure import measure_set

STEPS = ("measure", "checks")


def run_sanity(args: argparse.Namespace, harness_commit: str) -> int:
    paths = load_paths()
    config = load_config(Path(args.config), paths.data_root, args.workers)
    steps = tuple(args.only.split(",")) if args.only else STEPS
    unknown = [s for s in steps if s not in STEPS]
    if unknown:
        raise SystemExit(f"unknown step(s) {unknown}; steps are {', '.join(STEPS)}")
    chosen = set(args.sets.split(",")) if args.sets else {s.name for s in config.sets}
    sets = [s for s in config.sets if s.name in chosen]
    db = ResultsDb(paths.results_db)
    if "measure" in steps:
        for measured in sets:
            print(f"== measure {measured.name}: {measure_set(measured, paths, db, harness_commit)}",
                  flush=True)
    if "checks" in steps:
        from .checks import run_checks
        from .markdown import write_report
        report = run_checks(config, sets, paths, db)
        out = Path(args.out) if args.out else paths.data_root / "reports"
        markdown, data = write_report(report, out)
        print(f"wrote {markdown} and {data}")
        return 1 if report.has_flags_at_or_above("high") else 0
    return 0
