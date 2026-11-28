"""The acceptance screen of one change: a small benchmark run of base against candidate.

    python3 -m nceval.quick --codec av1 --preset faster --param a.b=1 [--param ...] \\
        [--base-param c.d=2 ...] [--commit HEAD] [--k K] [--json OUT]

The one acceptance path (owner, 2026-11-28: a dev screen IS a benchmark run). It runs
`tools/bench/devscreen.py screen`, the benchmark's own tools in a small configuration:

  - the rung's benchmark family on the fixed DEV clip set (eval/clipset/dev-screen.json:
    12 clips of the dev pool in the fast subset's class mix, videocall included, never a
    sealed or held-out clip), the full CBR ladder under the benchmark's conditions, 150-frame
    windows and 600-frame windows with a key every 150;
  - base (the commit at the preset, plus --base-param) and candidate (plus --param) coded on
    one c8i.2xlarge and one c8g.2xlarge spot box (tools/bench/fleet.py, box.py: one timed
    encode at a time on the timing CPU), each clip's pairs back to back on one core;
  - the stored streams decoded by our own decoder and scored on this PC's GPU
    (tools/bench/score.py);
  - the verdict, per chip, dJ + k dCPU from those same encodes, k the rung's front slope
    (nceval.front_k): IMPROVES THE FRONT when below 0 on both chips, DOES NOT IMPROVE
    otherwise, NO VERDICT when any clip lacks its quality or its CPU.

Each chip's result is one lever-ledger row (quality and CPU together, level "devscreen").
The packed, untimed screen this replaced and its opt-in CPU step (--cpu-plan, --cpu-summary)
are retired: their options are refused with this pointer.
"""

from __future__ import annotations

import argparse
import json
import subprocess
import sys
import time
from pathlib import Path

from . import heartbeat, launch, levers
from .config import load_paths

REPO = Path(__file__).resolve().parents[2]
DEVSCREEN = REPO / "tools" / "bench" / "devscreen.py"
LEVEL = "devscreen"
#: The screen's verdicts (tools/bench/devscreen.py, which a test keeps equal).
IMPROVES, DOES_NOT, NO_VERDICT = "IMPROVES THE FRONT", "DOES NOT IMPROVE", "NO VERDICT"
#: How each chip's CPU change is recorded in the ledger.
CPU_HOW = {"c8i": "dev screen: paired timed encodes on c8i.2xlarge (CPU-s, same encodes as J)",
           "c8g": "dev screen: paired timed encodes on c8g.2xlarge (CPU-s, same encodes as J)"}
#: The ledger's CPU fields: x86 for Granite Rapids, the Arm field for Graviton 4.
CPU_FIELDS = {"c8i": ("x86_pct", "x86_how"), "c8g": ("jetson_pct", "jetson_how")}
#: Options of the retired packed screen, refused with what replaced them.
RETIRED = {"--cpu-plan": "CPU now comes from the screen's own timed encodes",
           "--cpu-summary": "CPU now comes from the screen's own timed encodes",
           "--cpu-charge": "CPU now comes from the screen's own timed encodes",
           "--binary": "give --commit: both chips' release builds of a commit are timed",
           "--key-shares": "the DEV set codes the benchmark's windows (150, and 600 with a key "
                           "every 150)",
           "--rotation": "the DEV clip set is fixed", "--local": "the screen runs on rented "
           "timing boxes and this PC's GPU", "--workers": "the boxes time one encode at a time",
           "--over-budget": "the screen's size is fixed"}


def default_json(codec: str, preset: str) -> Path:
    """Where a result goes without --json: beside the screens' runs (kept with them)."""
    stamp = time.strftime("%Y%m%d-%H%M%S", time.gmtime())
    path = load_paths().data_root / "bench" / "devscreen" / "results" / f"{stamp}-{codec}-{preset}.json"
    path.parent.mkdir(parents=True, exist_ok=True)
    return path


def refuse_retired(argv: list[str]) -> None:
    for arg in argv:
        name = arg.split("=", 1)[0]
        if name in RETIRED:
            raise SystemExit(f"refused: {name} belongs to the retired packed screen: "
                             f"{RETIRED[name]} (python3 -m nceval.quick --help)")


def ledger_rows(result: dict, source: str) -> list[dict]:
    """One row per chip: the candidate's dJ with that chip's dCPU, and the verdict."""
    rows = []
    change = levers.pairs_to_dict(result["params"])
    for series, chip in sorted(result.get("chips", {}).items()):
        pct_field, how_field = CPU_FIELDS[series]
        rows.append(levers.make_row(
            codec=result["codec"], base=result["preset"],
            base_params=levers.pairs_to_dict(result["base_params"]), overrides=change,
            rate="cbr", level=f"{LEVEL}-{series}", draw="dev-screen", n=chip["clips"],
            j=chip["dj_pct"], lo=chip["score_low"], hi=chip["score_high"],
            **{pct_field: chip["dcpu_pct"], how_field: CPU_HOW[series]},
            k=result["k"], verdict=result["verdict"], commit=result["commit"][:12],
            source=source, kind="live"))
    return rows


def main(argv: list[str] | None = None) -> None:
    argv = list(argv if argv is not None else sys.argv[1:])
    refuse_retired(argv)
    p = argparse.ArgumentParser(prog="python3 -m nceval.quick", description=__doc__,
                                formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("--codec", required=True)
    p.add_argument("--preset", required=True, help="the rung: medium, fast, faster, ...")
    p.add_argument("--param", action="append", required=True, help="the change, name=value")
    p.add_argument("--base-param", action="append", default=[],
                   help="name=value on both sides: the change is judged on top of it")
    p.add_argument("--commit", default="HEAD", help="the build both sides run (default HEAD)")
    p.add_argument("--k", type=float, help="CPU charge (default: the rung's front slope, "
                   "nceval.front_k; an explicit k is warned about loudly)")
    p.add_argument("--json", help="write the result here (default: under "
                   "~/nanocodec-data/bench/devscreen/results)")
    p.add_argument("--dry-run", action="store_true",
                   help="plan, build and stage both chips' runs; launch nothing, record nothing")
    launch.add_arguments(p)
    args = p.parse_args(argv)
    out = Path(args.json) if args.json else default_json(args.codec, args.preset)
    command = [sys.executable, str(DEVSCREEN), "screen", "--codec", args.codec,
               "--preset", args.preset, "--commit", args.commit,
               *(a for v in args.param for a in ("--param", v)),
               *(a for v in args.base_param for a in ("--base-param", v))]
    if args.k is not None:
        command += ["--k", str(args.k)]
    if args.dry_run:
        command.append("--dry-run")
    if args.justify:
        command += ["--justify", args.justify]
    command += ["--json", str(out)]
    status = subprocess.call(command)
    if status != 0:
        raise SystemExit(f"the dev screen failed (exit {status})")
    if not args.dry_run:
        levers.record(ledger_rows(json.loads(out.read_text()), str(out)), "nceval.quick")


if __name__ == "__main__":
    with heartbeat.current():
        main()
