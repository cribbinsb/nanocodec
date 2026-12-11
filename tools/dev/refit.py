#!/usr/bin/env python3
"""Offline re-fit of tuned parameters from whole-pool captures (`nceval.refit`; docs/PROCEDURES.md
"Re-fit"; docs/analysis/offline-refit-inventory-2026-12-03.md).

    python3 tools/dev/refit.py list [--commit C]
    python3 tools/dev/refit.py fit TARGET [TARGET ...] | --all [--seed S] [--diagnostic]
    python3 tools/dev/refit.py report
    python3 tools/dev/refit.py emit --out FILE [--allow-stale]

`list`: every target, its datasets and whether each exists, is complete and is current for the
commit (no later commit touches its inputs). `fit`: fits on the FIT half of the active dev set (dev-A)
(families hashed by the seed, the hash `nceval.tune_spsa` uses), prints shipped and fitted
points on both halves, the per-content-class change and the worst check clips, and keeps the
result (`nceval.refit.RESULTS`). A target whose validation is measured and poor is refused
(`--diagnostic` shows it, never emitted); a stub says what it still needs. `report`: one table
of every kept fit. `emit`: the parameter lines the kept fits imply, with the commands that
screen them; nothing is applied.

Runs on this PC, read-only on the datasets, one niced thread is plenty (minutes).
"""

from __future__ import annotations

import argparse
import subprocess
import sys
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO / "eval"))
from nceval import devclips, refit  # noqa: E402


def head() -> str:
    return subprocess.run(["git", "rev-parse", "--short", "HEAD"], cwd=REPO,
                          capture_output=True, text=True, check=True).stdout.strip()


def cmd_list(a) -> None:
    sets, targets = refit.registry()
    commit = a.commit or head()
    print(f"datasets at {commit}:")
    for ds in sets.values():
        s = refit.dataset_status(ds, commit)
        print(f"  {ds.name:<26}{s['state']:<11}{s['detail']}")
    print("\ntargets:")
    for t in targets.values():
        kind = "model" if t.model else "STUB"
        print(f"  {t.name:<22}{kind:<6}{t.summary}")
        print(f"      sets: {', '.join(t.parameters)}")
        print(f"      datasets: {', '.join(t.datasets)}; validation: {t.validation.how}")
        if t.needs:
            print(f"      needs: {t.needs}")


def cmd_fit(a) -> int:
    _, targets = refit.registry()
    names = list(targets) if a.all else a.targets
    unknown = [n for n in names if n not in targets]
    if unknown or not names:
        raise SystemExit(f"name targets ({', '.join(targets)}) or --all; unknown: {unknown}")
    clips = devclips.dev_set_entries()
    commit = head()
    seed = a.seed or devclips.default_seed()
    runnable = [targets[n] for n in names if targets[n].model]
    minutes = sum(t.model.minutes for t in runnable)
    print(f"plan: fit {', '.join(t.name for t in runnable) or 'nothing'} on {len(clips)} dev-A "
          f"clips (seed {seed}), read-only datasets, this PC, about {minutes:.0f} min, $0",
          flush=True)
    refused = 0
    for name in names:
        target = targets[name]
        if target.model is None:
            print(f"\ntarget {name}: NOT IMPLEMENTED (stub). Needs: {target.needs}")
            continue
        result = refit.run_fit(target, a, clips, seed, commit)
        print()
        print("\n".join(refit.format_fit(result, target.model)), flush=True)
        refused += "refused" in result
        print(f"  kept: {refit.save_result(result, a.results)}")
    return 3 if refused else 0


def cmd_report(a) -> None:
    results = refit.load_results(a.results)
    if not results:
        raise SystemExit(f"no fits kept in {a.results}: run `refit.py fit` first")
    print("\n".join(refit.report_lines(results)))


def cmd_emit(a) -> None:
    refit.registry()
    lines = refit.emit_lines(refit.load_results(a.results), a.allow_stale)
    a.out.write_text("\n".join(lines) + "\n")
    print("\n".join(lines))
    print(f"written: {a.out} (not applied)")


def main(argv: list[str] | None = None) -> int:
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawTextHelpFormatter)
    p.add_argument("--results", type=Path, default=refit.RESULTS,
                   help="where fits are kept (default %(default)s)")
    sub = p.add_subparsers(dest="command", required=True)
    s = sub.add_parser("list", help="targets and their datasets' state")
    s.add_argument("--commit", help="judge the datasets current for this commit (HEAD)")
    f = sub.add_parser("fit", help="fit targets on the FIT half, report both halves")
    f.add_argument("targets", nargs="*")
    f.add_argument("--all", action="store_true")
    f.add_argument("--seed", help="the split's seed (default: today's, UTC)")
    f.add_argument("--diagnostic", action="store_true",
                   help="show a target whose validation is poor (never emitted)")
    sub.add_parser("report", help="one table of every kept fit")
    e = sub.add_parser("emit", help="the parameter lines the kept fits imply (not applied)")
    e.add_argument("--out", type=lambda v: Path(v).expanduser().resolve(), required=True)
    e.add_argument("--allow-stale", action="store_true",
                   help="emit from datasets that are not current (flagged in the file)")
    a = p.parse_args(argv)
    return {"list": cmd_list, "fit": cmd_fit, "report": cmd_report,
            "emit": cmd_emit}[a.command](a) or 0


if __name__ == "__main__":
    sys.exit(main())
