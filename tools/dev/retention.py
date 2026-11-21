#!/usr/bin/env python3
"""Keep what the retention manifest lists, sweep the rest (eval/nceval/retention.py).

    python3 tools/dev/retention.py status [--all]     # unlisted paths: sizes, live or sweepable
    python3 tools/dev/retention.py check PATH...      # non-zero if any PATH is kept
    python3 tools/dev/retention.py sweep [--apply]    # remove the sweepable ones (lists without --apply)
    python3 tools/dev/retention.py verify-release     # the release's durable stores, or fail

Every deletion under ~/nanocodec-data, by an agent or the coordinator, runs `check`
first (docs/PROCEDURES.md "Data retention"). `sweep` removes only paths the manifest
does not cover, that are past its grace period and that nothing uses, one literal path
at a time, and prints each with the bytes freed. `verify-release` is the release's
pre-flight (opt-in until after 0.6.0): it names each missing store and what it costs.
"""

from __future__ import annotations

import argparse
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "eval"))
from nceval import retention  # noqa: E402

GB = 1e9


def show_status(show_all: bool) -> int:
    rows = retention.status()
    sweepable = [r for r in rows if not r.live]
    live = [r for r in rows if r.live]
    print(f"{'GB':>7}  {'age h':>6}  path")
    for r in sorted(sweepable, key=lambda r: -r.bytes):
        print(f"{r.bytes / GB:7.2f}  {r.age_hours:6.0f}  {r.rel}")
    print(f"sweepable (unlisted, past grace, unused): {len(sweepable)} paths, "
          f"{sum(r.bytes for r in sweepable) / GB:.1f} GB")
    if show_all:
        for r in sorted(live, key=lambda r: -r.bytes):
            print(f"{r.bytes / GB:7.2f}  {r.age_hours:6.0f}  {r.rel}  [live: {r.live}]")
    print(f"unlisted but live (kept for now): {len(live)} paths, "
          f"{sum(r.bytes for r in live) / GB:.1f} GB")
    return 0


def check(paths: list[str]) -> int:
    refused = 0
    for raw in paths:
        path = Path(raw).expanduser().absolute()
        entry = retention.guard(path)
        if entry is not None:
            print(retention.refusal(path, entry), file=sys.stderr)
            refused += 1
        else:
            print(f"ok: {path} is not kept by the manifest")
    return 1 if refused else 0


def verify_release() -> int:
    problems = retention.verify_release()
    for line in problems:
        print(f"RELEASE PRE-FLIGHT: {line}", file=sys.stderr)
    if not problems:
        print("release pre-flight: every durable store the release needs is present")
    return 1 if problems else 0


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    sub = parser.add_subparsers(dest="command", required=True)
    status = sub.add_parser("status")
    status.add_argument("--all", action="store_true", help="also list the live unlisted paths")
    sub.add_parser("check").add_argument("paths", nargs="+")
    sweep = sub.add_parser("sweep")
    sweep.add_argument("--apply", action="store_true", help="remove (default: list only)")
    sub.add_parser("verify-release")
    args = parser.parse_args()
    if args.command == "status":
        return show_status(args.all)
    if args.command == "check":
        return check(args.paths)
    if args.command == "sweep":
        retention.sweep(apply=args.apply)
        return 0
    return verify_release()


if __name__ == "__main__":
    sys.exit(main())
