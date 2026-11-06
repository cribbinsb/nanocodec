"""Command line for the evaluation harness. Run from the eval/ directory:

    python3 -m nceval sweep  --clipset FILE --encoders a,b --intra-period 60
    python3 -m nceval report --clipset FILE --anchor openh264-baseline --metric psnr_yuv
    python3 -m nceval speed  --clipset FILE --clip NAME --encoders a,b

See eval/README.md for the full workflow.
"""

from __future__ import annotations

import argparse
import platform
import subprocess
import sys
from pathlib import Path
from statistics import median

from . import report, speed
from .clips import ClipSet, load_clipset
from .config import load_paths
from .encoders import ANCHORS, CodingStructure, EncoderAdapter
from .results import ResultsDb
from .sweep import Sweep, SweepConfig, nominal_targets

PRIMARY_METRICS = ("psnr_yuv", "vmaf_neg", "xpsnr_y")


def main(argv: list[str] | None = None) -> int:
    args = _parser().parse_args(argv)
    paths = load_paths()
    db = ResultsDb(paths.results_db)
    clipset = load_clipset(Path(args.clipset), paths.data_root)
    if getattr(args, "split", None):
        clipset = clipset.select(split=args.split)
    structure = CodingStructure(intra_period_frames=args.intra_period,
                                temporal_layers=args.temporal_layers)
    cfg = SweepConfig(structure=structure, max_frames=args.max_frames,
                      workers=getattr(args, "workers", 1))
    return args.handler(args, paths, db, clipset, cfg)


def _cmd_sweep(args, paths, db, clipset: ClipSet, cfg: SweepConfig) -> int:
    Sweep(paths, db, _harness_commit()).run(_encoders(args.encoders), list(clipset.clips), cfg)
    print(report.format_failures(db))
    return 0 if not db.failures() else 1


def _cmd_report(args, paths, db, clipset: ClipSet, cfg: SweepConfig) -> int:
    for metric in args.metric.split(","):
        rows = report.compute(db, clipset, args.anchor, metric, cfg.structure_tag,
                              platform.machine())
        print(report.format_report(rows, args.anchor, metric, args.per_clip))
        print()
    print(report.format_failures(db))
    return 0


def _cmd_speed(args, paths, db, clipset: ClipSet, cfg: SweepConfig) -> int:
    matches = [c for c in clipset.clips if c.name == args.clip]
    if not matches:
        print(f"clip {args.clip!r} not in clip set", file=sys.stderr)
        return 2
    clip = matches[0]
    frames = min(clip.frames, cfg.max_frames or clip.frames)
    target = args.target_kbps or median(nominal_targets(clip))
    results = speed.measure(_encoders(args.encoders), clip, cfg.structure, cfg.structure_tag,
                            target, frames, args.core, args.runs, db, paths, _harness_commit())
    print(speed.format_speed(results, args.anchor, clip, speed.machine_conditions()))
    return 0


def _encoders(names: str) -> list[EncoderAdapter]:
    unknown = [n for n in names.split(",") if n not in ANCHORS]
    if unknown:
        raise SystemExit(f"unknown encoder(s) {unknown}; known: {', '.join(ANCHORS)}")
    return [ANCHORS[n] for n in names.split(",")]


def _harness_commit() -> str:
    repo = Path(__file__).resolve().parents[2]
    def git(*a: str) -> str:
        return subprocess.run(["git", "-C", str(repo), *a], capture_output=True,
                              text=True).stdout.strip()
    commit = git("rev-parse", "--short", "HEAD") or "unknown"
    return commit + ("-dirty" if git("status", "--porcelain") else "")


def _parser() -> argparse.ArgumentParser:
    p = argparse.ArgumentParser(prog="nceval", description=__doc__,
                                formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = p.add_subparsers(required=True)

    def common(sp: argparse.ArgumentParser) -> None:
        sp.add_argument("--clipset", required=True, help="clip set JSON (eval/clipset)")
        sp.add_argument("--intra-period", type=int, default=60, help="frames between IDRs")
        sp.add_argument("--temporal-layers", type=int, default=1, choices=(1, 2, 3))
        sp.add_argument("--max-frames", type=int, help="encode at most this many frames")
        sp.add_argument("--split", choices=("train", "val", "test"))

    sweep = sub.add_parser("sweep", help="fixed-QP RD sweep + conformance + metrics")
    common(sweep)
    sweep.add_argument("--encoders", required=True, help="comma-separated anchor names")
    sweep.add_argument("--workers", type=int, default=8)
    sweep.set_defaults(handler=_cmd_sweep)

    rep = sub.add_parser("report", help="BD-rate tables from the results database")
    common(rep)
    rep.add_argument("--anchor", default="openh264-baseline")
    rep.add_argument("--metric", default=",".join(PRIMARY_METRICS),
                     help="comma-separated metric names")
    rep.add_argument("--per-clip", action="store_true")
    rep.set_defaults(handler=_cmd_report)

    spd = sub.add_parser("speed", help="pinned single-core timing")
    common(spd)
    spd.add_argument("--clip", required=True)
    spd.add_argument("--encoders", required=True)
    spd.add_argument("--anchor", default="openh264-baseline")
    spd.add_argument("--core", type=int, default=2, help="CPU core to pin to")
    spd.add_argument("--runs", type=int, default=speed.MIN_TIMED_RUNS)
    spd.add_argument("--target-kbps", type=float,
                     help="time each encoder at its sweep point nearest this rate "
                          "(default: the clip's middle target)")
    spd.set_defaults(handler=_cmd_speed)
    return p


if __name__ == "__main__":
    sys.exit(main())
