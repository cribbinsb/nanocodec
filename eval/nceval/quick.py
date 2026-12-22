"""The adoption screen: benchmark runs of base against candidate, on warm pools, sized to decide.

    python3 -m nceval.quick --codec av1 --preset faster --param a.b=1 [--param ...] \\
        [--arm RUNG:a.b=1,c.d=2 ...] [--plan ARMS.json] [--both-param e.f=3 ...] \\
        [--commit HEAD] [--base-commit SHA] [--k K] [--key-size | --unify] [--draw SEED] \\
        [--disjoint-from RESULT.json] [--fast-loop [--loop-clips N | --clips A,B] [--timed-fast-loop]
        [--long-window]] [--json OUT]
        [--timing-cpus 14,15] [--instruction-workers N] [--dry-run]
        [--paid [--pool-boxes MAX] [--chips c8i[,c8g]] [--idle-minutes M]]
    python3 -m nceval.quick --codec av1 --resume RUN [RUN ...] [--json OUT]

The one adoption path for a stream-changing change (owner, 2026-11-28: a dev screen IS a
benchmark run; 2026-11-29: "improve the methodology so it's reliable"). It runs
`tools/bench/devscreen.py screen`, the benchmark's own tools in a small configuration:

  - `--both-param NAME=V` runs on both sides (with `--base-commit`, both builds); `--param`,
    `--arm` and plan values run on the candidate only. A `--base-commit` screen prints each
    arm's two sides in its header and records them in the result (`"sides"`).
  - each arm (--preset with --param, every --arm, every --plan entry) is the rung's
    benchmark family on the day's draw of the dev pool (one clip per source family, the
    pool's class mix, never a sealed or held-out clip), the full CBR ladder under the
    benchmark's conditions, base and candidate interleaved per clip on one core of the warm
    pools' c8i.2xlarge and c8g.2xlarge spot boxes, scored on this PC's GPU (or its CPUs with
    NC_SCORE_BACKEND=libvmaf: tools/bench/localscore.py, the same numbers);
  - per clip, score = dJ + k dCPU from those same encodes (k the rung's front slope),
    averaged over the chips;
  - the sequential rule (`nceval.adoption`): 16 clips, stopped when the change
    has little chance of being worth it; then 48 more, BETTER ON BALANCE when the expected
    score, the clips weighed with the prior stated at launch, is below the change's allowance.
    State the prior: `--prior MEAN,SD --prior-why TEXT`, or `--prior-from RESULT` for the same
    change's results at other presets or codecs. Allowance: 0; +0.3 for `--key-size` (smaller
    key frames) and `--unify` (a setting made uniform or monotone, a special case removed);
    -0.3 for `--special-case` (one added). NO VERDICT when
    any clip lacks its quality or its CPU. A clip worse by more than 8 % in dJ is named for a
    look whatever the mean says.
  - `--disjoint-from RESULT` draws only families that result did not code: the fresh
    confirmation of a bundle, or of a day's net progress, against the winner's curse.
  - `--fast-loop` codes `--loop-clips` clips (default 16), half the fixed hard list
    (eval/configs/fast-loop-fixed.json, each clip with why it is there) and half the day's
    stratified draw of the rest of the active dev set (dev-A) (nceval.devclips; owner, 2026-12-03:
    "a set of deliberately diverse and difficult examples that are fixed (say half) + a random
    but diverse other half"), one stage, ranked FAST LOOP BETTER / WORSE with each half's score
    beside it: for ranking ideas only, never an adoption. `--clips A,B` codes named clips
    instead, for diagnosis only: "DIAGNOSTIC: hand-picked clips, not evidence", and the result
    carries `evidence: false`. Its CPU is instructions by default (owner,
    2026-12-02: fast loops queued 30+ min on the two timing cores): every job coded untimed
    under `perf stat -e instructions:u`, `--instruction-workers` (default 8) at once on this
    PC's general cores, never a timing core and never under the timing lock; it
    is free and labelled "CPU = instructions". `--timed-fast-loop` times it instead (with
    on the timing cores, or with `--paid` on the paid chips).
  - `--fast-loop --long-window` (tools/bench/longwindow.py) ranks key and rate-control ideas on
    long windows: the same two halves among clips of 900+ frames (12 by default), each arm at
    both key shares (1/150 on 600 frames, 1/300
    on 900), judged on that window, with a key report (first and periodic keys' bytes and
    quality from the same points' every-frame scores). The one way to measure long windows: a
    private window scorer is forbidden (owner, 2026-12-02). Ranking only.
  - The screen is local by default (owner, 2026-12-01: shared, non-SIMD changes need not be
    timed on both benchmark chips; the default since 2026-12-10): the same draw, plan, scoring and rule with one series, `pc`: every encode timed
    on this PC's reserved timing cores, scored on its GPU, and a matched subset's perf
    instruction counts checking the times (`tools/bench/localscreen.py`); a gap between the two
    gives "NO VERDICT (paid screen required)". It costs nothing. `--paid` times on the chips'
    pools instead: SIMD kernels, ISA dispatch, memory-bound changes, a "paid screen required"
    verdict and milestone confirmations (docs/PROCEDURES.md "Local screen").
  - `--paid --chips c8i --pool-boxes 8` (owner, 2026-12-03: "ok lets go for 8 small machines")
    times
    the screen on the x86 pool alone, at most eight c8i.2xlarge spot boxes: every clip of the
    draw, each clip's base and candidate pairs on one box (box bias cancels), units longest
    first across the boxes (fleet.WorkQueue), quality from those same encodes' streams. The
    adoption rule's "each chip's mean" is then that one chip's; the row's Arm field says it was
    not measured. `--idle-minutes 20` keeps the pool warm between a session's screens.

`--resume` takes up screens already submitted whose calling process is gone (a crash, a timeout,
a closed session): it waits for their pool requests to be routed into the named runs (names or
directories under ~/nanocodec-data/bench/devscreen/runs, either chip's), then judges and records
them as the screen would (`devscreen.py judge`; an adoption screen goes on to its stage 2).

Each arm is one lever-ledger row (quality and both chips' CPU; level "devscreen" for an
adoption screen, "devscreen-fastloop" for a ranking; "devscreen-local" and
"devscreen-local-fastloop" with the PC's CPU for the local screen; "devscreen-local-fastloop-instr" for
the instruction fast loop, its CPU field the instruction change). The packed, untimed screen this replaced
and its opt-in CPU step (--cpu-plan, --cpu-summary) are retired: their options are refused
with this pointer.
"""

from __future__ import annotations

import argparse
import subprocess
import sys
import time
from pathlib import Path

from . import adoption, heartbeat, levers
from .config import load_paths

REPO = Path(__file__).resolve().parents[2]
DEVSCREEN = REPO / "tools" / "bench" / "devscreen.py"
LEVEL, FAST_LOOP_LEVEL = "devscreen", "devscreen-fastloop"
#: A local screen's rows (one series, this PC): adoption and ranking.
LOCAL_LEVEL, LOCAL_FAST_LOOP_LEVEL = "devscreen-local", "devscreen-local-fastloop"
#: The instruction fast loop's rows (CPU = instructions, ranking only).
INSTRUCTION_FAST_LOOP_LEVEL = "devscreen-local-fastloop-instr"
#: A long-window fast loop's rows (one per key share; tools/bench/longwindow.py): its level is
#: the fast loop's with this suffix, its draw the long set and the share.
LONG_WINDOW_SUFFIX = "-long"
#: An adoption screen stopped by its hard check before the draw (tools/bench/hardcheck.py):
#: its row is the hard clips', at the screen's level with this suffix, draw `hard:<seed>`.
HARD_SUFFIX = "-hard"
INSTRUCTION_CPU_HOW = ("fast loop, CPU = instructions, not time: perf instructions:u of every "
                       "encode over the ladder on the PC (ranking only, never an adoption)")
#: The screen's verdicts (nceval.adoption's).
IMPROVES, DOES_NOT, NO_VERDICT = adoption.IMPROVES, adoption.DOES_NOT, adoption.NO_VERDICT
#: How each chip's CPU change is recorded in the ledger.
CPU_HOW = {"c8i": "dev screen: paired timed encodes on c8i.2xlarge (CPU-s, same encodes as J)",
           "c8g": "dev screen: paired timed encodes on c8g.2xlarge (CPU-s, same encodes as J)",
           "pc": "local screen: paired timed encodes on the PC's timing cores (5950X, CPU-s, "
                 "same encodes as J)"}
#: The ledger's CPU fields: x86 for Granite Rapids (or the PC), the Arm field for Graviton 4.
CPU_FIELDS = {"c8i": ("x86_pct", "x86_how"), "c8g": ("jetson_pct", "jetson_how"),
              "pc": ("x86_pct", "x86_how")}
#: A local row's Arm field: why it has no Arm figure.
LOCAL_ARM_HOW = ("not measured: local screen (owner, 2026-12-01: a shared, non-SIMD change is "
                 "timed on one representative machine; streams are identical across ISAs)")
#: A c8i-only screen's (`--chips c8i`) Arm field: why it has no Arm figure.
C8I_ONLY_ARM_HOW = ("not measured: x86 pool screen (--chips c8i; owner, 2026-12-03: eight "
                    "c8i.2xlarge timing boxes; streams are identical across ISAs)")
#: Retired options (most of them the packed screen's), refused with what replaced them.
RETIRED = {"--cpu-plan": "CPU now comes from the screen's own timed encodes",
           "--cpu-summary": "CPU now comes from the screen's own timed encodes",
           "--cpu-charge": "CPU now comes from the screen's own timed encodes",
           "--binary": "give --commit: both chips' release builds of a commit are timed",
           "--key-shares": "the DEV set codes the benchmark's windows (150, and 600 with a key "
                           "every 150)",
           "--rotation": "the draw rotates daily (--draw SEED)",
           "--workers": "the boxes time one encode at a time (local: --instruction-workers)",
           "--local": "the local screen is the default (2026-12-10); --paid times on the chips",
           "--over-budget": "the screen's size is the adoption rule's (nceval.adoption)"}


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
            raise SystemExit(f"refused: {name} is retired: {RETIRED[name]} "
                             "(python3 -m nceval.quick --help)")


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
        hard = arm.get("hard_check") or {}
        stopped_early = bool(hard.get("stop"))
        if stopped_early:  # the hard check stopped it: the row is the figures that decided
            chips = hard["chips"]
        if not chips:
            continue  # no verdict: nothing measured to record (its reasons are in the JSON)
        quality = next(iter(chips.values()))
        draw = arm.get("draw")
        flags = (arm.get("decision") or {}).get("flags") or []
        cpu = {}
        for series, chip in chips.items():
            pct_field, how_field = CPU_FIELDS[series]
            cpu.update({pct_field: chip["dcpu_pct"], how_field: CPU_HOW[series]})
        local = "pc" in chips
        if local:
            check = arm.get("local_cpu") or {}
            cpu["x86_how"] += f"; instruction check: {check.get('reason', 'none')}"
            cpu["jetson_how"] = LOCAL_ARM_HOW
        elif "c8g" not in chips:
            cpu["jetson_how"] = C8I_ONLY_ARM_HOW
        levels = (LOCAL_LEVEL, LOCAL_FAST_LOOP_LEVEL) if local else (LEVEL, FAST_LOOP_LEVEL)
        if arm.get("cpu_measure") == "instructions":  # devscreen.CPU_INSTRUCTIONS
            cpu["x86_how"] = INSTRUCTION_CPU_HOW
            levels = (None, INSTRUCTION_FAST_LOOP_LEVEL)
        level = levels[0] if draw else levels[1]
        loop = arm.get("loop") or {}
        draw_name = f"adoption:{draw['seed']}" if draw else loop.get("draw", "dev-screen")
        if stopped_early:
            level, draw_name = level + HARD_SUFFIX, f"hard:{draw['seed']}"
        if arm.get("key_period"):  # tools/bench/longwindow.py
            level += LONG_WINDOW_SUFFIX
            draw_name += f":1/{arm['key_period']}"
        rows.append(levers.make_row(
            codec=arm["codec"], base=arm["preset"],
            base_params=levers.pairs_to_dict(arm["base_params"]),
            overrides=levers.pairs_to_dict(arm["params"]), rate="cbr",
            level=level, draw=draw_name, n=quality["clips"],
            j=quality["dj_pct"],
            guards=[f"look: {f['clip']} dJ {f['dj_pct']:+.1f} %" for f in flags] if draw
            else None,
            lo=quality["dj_low"], hi=quality["dj_high"], **cpu, k=arm["k"],
            change=code_change(arm), verdict=arm["verdict"], commit=arm["commit"][:12],
            source=source, kind="live"))
    return rows


def main(argv: list[str] | None = None) -> None:
    """Every option but --json goes to `devscreen.py screen` as given (its --help lists them:
    --preset with --param, repeated --arm RUNG:NAME=V,..., --plan, --both-param, --commit,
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
                   "--json", str(out), "--record"]
    else:
        command = [sys.executable, str(DEVSCREEN), "screen", "--codec", args.codec, *rest,
                   "--json", str(out), *(["--dry-run"] if args.dry_run else ["--record"])]
    status = subprocess.call(command)
    if status != 0:
        raise SystemExit(f"the dev screen failed (exit {status})")
    # each arm's row is written by the screen as it is judged (devscreen --record)


if __name__ == "__main__":
    with heartbeat.current():
        main()
