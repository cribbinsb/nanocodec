"""Command line for the evaluation harness's GPU scoring service. Run from the eval/ directory.

    python3 -m nceval gpu-status    (VMAFx scoring servers: memory, load, idle time)
    python3 -m nceval gpu-swap TOOL (blue-green swap of the VMAFx build, identity first)

Quality is measured by the benchmark's tools (tools/bench) and the dev screens
(`python3 -m nceval.quick`); the fixed-QP sweep, report, speed, remeasure, scoreboard and
sanity commands that scored the encoder's reconstruction were removed on 2026-12-09
(docs/PROCEDURES.md "Rules").
"""

from __future__ import annotations

import argparse
import sys
from pathlib import Path

from .config import load_paths


def main(argv: list[str] | None = None) -> int:
    args = _parser().parse_args(argv)
    return args.handler(args)


def _cmd_gpu_status(args) -> int:
    from . import gpuserve
    print(gpuserve.format_status(gpuserve.servers()))
    return 0


def _cmd_gpu_swap(args) -> int:
    from . import gpuswap
    pairs = [gpuswap.parse_pair(values) for values in args.pair or []]
    tolerance = {m: float(b) for m, b in (t.split("=", 1) for t in args.tolerate)}
    print(gpuswap.swap(Path(args.tool), pairs, load_paths(), args.allow_drain, tolerance))
    return 0


def _parser() -> argparse.ArgumentParser:
    p = argparse.ArgumentParser(prog="nceval", description=__doc__,
                                formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = p.add_subparsers(dest="command", required=True)
    gpu = sub.add_parser("gpu-status", help="VMAFx scoring servers: state, GPU memory, idle time "
                         "(nceval.gpuserve)")
    gpu.set_defaults(handler=_cmd_gpu_status)
    swp = sub.add_parser("gpu-swap", help="make TOOL the VMAFx build new points score on, once "
                         "proven bit-identical to the current one (nceval.gpuswap)")
    swp.add_argument("tool", help="the new build's tools/vmaf")
    swp.add_argument("--pair", nargs=4, action="append", metavar=("REF", "DIST", "WxH", "FPS"),
                     help="also compare on these raw 8-bit 4:2:0 files (repeatable)")
    swp.add_argument("--tolerate", action="append", default=[], metavar="METRIC=ABS",
                     help="an intended precision change: METRIC may differ by at most ABS per "
                          "frame and pooled; every other value must stay identical")
    swp.add_argument("--allow-drain", action="store_true",
                     help="swap to another server generation (drains the old pool)")
    swp.set_defaults(handler=_cmd_gpu_swap)
    return p


if __name__ == "__main__":
    sys.exit(main())
