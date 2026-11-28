"""The acceptance screen: small benchmark runs of base against candidate, on warm pools.

    python3 -m nceval.quick --codec av1 --preset faster --param a.b=1 [--param ...] \\
        [--arm RUNG:a.b=1,c.d=2 ...] [--plan ARMS.json] [--base-param e.f=3 ...] \\
        [--commit HEAD] [--base-commit SHA] [--k K] [--json OUT] [--pool-boxes 6] [--dry-run]
    python3 -m nceval.quick --codec av1 --resume RUN [RUN ...] [--json OUT]

The one acceptance path (owner, 2026-11-28: a dev screen IS a benchmark run). It runs
`tools/bench/devscreen.py screen`, the benchmark's own tools in a small configuration:

  - each arm (--preset with --param, every --arm, every --plan entry) is the rung's
    benchmark family on the fixed DEV clip set (eval/clipset/dev-screen.json: 12 clips of
    the dev pool in the fast subset's class mix, videocall included, never a sealed or
    held-out clip), the full CBR ladder under the benchmark's conditions, 150-frame windows
    and 600-frame windows with a key every 150;
  - base (the commit at the rung, plus --base-param: also a base not yet accepted, so a
    chain can screen its next step before this one's verdict) and candidate (plus the arm's
    parameters), interleaved per clip on one core of a warm pool's c8i.2xlarge and
    c8g.2xlarge spot boxes (tools/bench/devpool.py; fleet.py and box.py: one timed encode at
    a time on the timing CPU); all arms of a call, and all calls, share the pools;
  - the stored streams decoded by our own decoder and scored on this PC's GPU
    (tools/bench/score.py);
  - each arm's verdict, per chip, dJ + k dCPU from those same encodes, k the rung's front
    slope (nceval.front_k): IMPROVES THE FRONT when below 0 on both chips, DOES NOT IMPROVE
    otherwise, NO VERDICT when any clip lacks its quality or its CPU.

`--resume` takes up screens already submitted whose calling process is gone (a crash, a timeout,
a closed session): it waits for their pool requests to be routed into the named runs (names or
directories under ~/nanocodec-data/bench/devscreen/runs, either chip's), then judges and records
them as the screen would (`devscreen.py judge`). Resubmitting would code them again.

Each arm is one lever-ledger row (quality and both chips' CPU, level "devscreen").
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

from . import heartbeat, levers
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


def default_json(codec: str) -> Path:
    """Where a result goes without --json: beside the screens' runs (kept with them)."""
    stamp = time.strftime("%Y%m%d-%H%M%S", time.gmtime())
    path = load_paths().data_root / "bench" / "devscreen" / "results" / f"{stamp}-{codec}.json"
    path.parent.mkdir(parents=True, exist_ok=True)
    return path


def refuse_retired(argv: list[str]) -> None:
    for arg in argv:
        name = arg.split("=", 1)[0]
        if name in RETIRED:
            raise SystemExit(f"refused: {name} belongs to the retired packed screen: "
                             f"{RETIRED[name]} (python3 -m nceval.quick --help)")


def code_change(arm: dict) -> str | None:
    """A `--base-commit` arm's change: the code between the two builds."""
    base = arm.get("base_commit")
    return f"code {base[:12]}..{arm['commit'][:12]}" if base else None


def ledger_rows(result: dict, source: str) -> list[dict]:
    """One row per arm: the candidate's dJ (the same streams on both chips) and its interval,
    each chip's dCPU (x86: c8i, the Arm field: c8g), and the verdict."""
    rows = []
    for arm in result["arms"]:
        chips = arm.get("chips", {})
        if not chips:
            continue  # no verdict: nothing measured to record (its reasons are in the JSON)
        quality = next(iter(chips.values()))
        cpu = {}
        for series, chip in chips.items():
            pct_field, how_field = CPU_FIELDS[series]
            cpu.update({pct_field: chip["dcpu_pct"], how_field: CPU_HOW[series]})
        rows.append(levers.make_row(
            codec=arm["codec"], base=arm["preset"],
            base_params=levers.pairs_to_dict(arm["base_params"]),
            overrides=levers.pairs_to_dict(arm["params"]), rate="cbr", level=LEVEL,
            draw="dev-screen", n=quality["clips"], j=quality["dj_pct"],
            lo=quality["dj_low"], hi=quality["dj_high"], **cpu, k=arm["k"],
            change=code_change(arm), verdict=arm["verdict"], commit=arm["commit"][:12],
            source=source, kind="live"))
    return rows


def main(argv: list[str] | None = None) -> None:
    """Every option but --json goes to `devscreen.py screen` as given (its --help lists them:
    --preset with --param, repeated --arm RUNG:NAME=V,..., --plan, --base-param, --commit,
    --base-commit, the pool's options)."""
    argv = list(argv if argv is not None else sys.argv[1:])
    refuse_retired(argv)
    p = argparse.ArgumentParser(prog="python3 -m nceval.quick", description=__doc__,
                                formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("--codec", required=True)
    p.add_argument("--json", help="write the result here (default: under "
                   "~/nanocodec-data/bench/devscreen/results)")
    p.add_argument("--dry-run", action="store_true",
                   help="plan, build and write the runs; submit nothing, record nothing")
    p.add_argument("--resume", nargs="+", metavar="RUN",
                   help="judge screens already submitted (their runs) instead of a new screen")
    args, rest = p.parse_known_args(argv)
    out = Path(args.json) if args.json else default_json(args.codec)
    if args.resume:
        command = [sys.executable, str(DEVSCREEN), "judge", *args.resume, *rest,
                   "--json", str(out)]
    else:
        command = [sys.executable, str(DEVSCREEN), "screen", "--codec", args.codec, *rest,
                   "--json", str(out), *(["--dry-run"] if args.dry_run else [])]
    status = subprocess.call(command)
    if status != 0:
        raise SystemExit(f"the dev screen failed (exit {status})")
    if not args.dry_run:
        levers.record(ledger_rows(json.loads(out.read_text()), str(out)), "nceval.quick")


if __name__ == "__main__":
    with heartbeat.current():
        main()
