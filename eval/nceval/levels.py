"""The pool levels: L1 quick, L2 adopt, L3 final, on the day's rotating draw.

`nceval.screen` (real mode, `--clips adopt`, the default) runs the levels of
nceval.pool's draw in order, candidate vs anchor in CBR on the ladder:

    level   clips                                   rungs        measured (loaded machine)
    quick   24 families, every stratum              outer three  ~2 min
    adopt   48 more, disjoint                       all four     ~9 min
    final   every other pool family (one clip each) all four     ~17 min, in parts

Each level is decided on its per-clip J deltas (nceval.interval): L1 and L2
stop only a confidently worse candidate; L3 adopts when the interval
favours it, judged on L2 and L3's clips together (both full ladder).
`--max-level 2` stops after L2 (ranking ideas; not adoption evidence). The
draw (rotation key, clips and start frames) is in the result JSON.

L3 runs with NC_GPU_SLOTS raised to FINAL_GPU_SLOTS unless already set (as
the chart re-scores do: L3 is one long job that keeps the GPU busy).

`python3 -m nceval.levels final-check --old A --new B --codecs h264,av1`
compares two builds (commits or binaries) on the day's L3: after every
preset bundle, and daily.
"""

from __future__ import annotations

import argparse
import json
import os
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

from . import buildinfo, interval, jreal, pool
from .cbr import Family, clip_targets
from .clips import Clip
from .codecs import Codec
from .config import Paths, load_paths
from .encoders.nanocodec import read_preset
from .gatepolicy import EVALUATION_GATE, GatePolicy
from .realuse import (DEFAULT_FRAMES, DEFAULT_WORKERS, LADDER_KBPS, Runner, Track,
                      add_periodic_pulse, format_stage, one_per_class, param_args, run_step)
from .stages import ALL_FOUR, OUTER_THREE, Stage

RUNGS = {pool.QUICK: OUTER_THREE, pool.ADOPT: ALL_FOUR, pool.FINAL: ALL_FOUR}
FINAL_GPU_SLOTS = 8
GPU_SLOTS_ENV = "NC_GPU_SLOTS"
#: Levels whose clips L3's adoption interval pools (same full ladder).
FINAL_POOLED = (pool.ADOPT, pool.FINAL)


def usable(clip: Clip) -> bool:
    """Enough ladder rungs under the clip's 50% cap for a BD-rate."""
    return len(clip_targets(clip, LADDER_KBPS)) >= jreal.BD_MIN_POINTS


def run(runner: Runner, families: tuple[Family, Family], paths: Paths,
        args: argparse.Namespace, levels: tuple[str, ...] | None = None) -> dict:
    """Run the levels in order, stopping at a confident loss; the result fields."""
    levels = levels or pool.LEVELS[:args.max_level]
    frames = int(args.frames)
    draw = pool.draw(pool.load_pool(paths, usable), pool.rotation_key(args.rotation), frames)
    print(f"pool draw {draw.key}: " + ", ".join(
        f"{level} {len(draw.levels[level])} clips" for level in levels), flush=True)
    stages, per_level = [], {}
    for level in levels:
        if level == pool.FINAL:
            os.environ.setdefault(GPU_SLOTS_ENV, str(FINAL_GPU_SLOTS))
        if not draw.levels[level]:
            print(f"{level}: no pool families left for this level", flush=True)
            continue
        started = time.monotonic()
        track = Track(level, draw.levels[level], None, [])
        stage = Stage(level, None, RUNGS[level], 0.0)
        run_step(runner, families, [(track, stage)], frames, True, args, early_stop=False,
                 announce=False)
        result = track.stages[-1]
        rows = result["per_clip"]
        if level == pool.FINAL:
            pooled = {name: row for s in stages if s["stage"] in FINAL_POOLED
                      for name, row in s["per_clip"].items()}
            rows = {**pooled, **rows}
            pulse = one_per_class(draw.levels[level])
            add_periodic_pulse(runner, *families, pulse, frames, result["per_clip"], level)
            result["summary"] = jreal.summarise(result["per_clip"])
            result["verdict"] = jreal.objective(result["summary"], args.dcpu, 0.0, args.k)
        stats = interval.interval(rows, args.dcpu, args.k)
        result["interval"] = stats
        result["decision"] = interval.decide(stats, final=level == pool.FINAL)
        wall = time.monotonic() - started
        per_level[level] = {"decision": result["decision"], **stats,
                            "guards": result["verdict"]["guards"], "wall_seconds": round(wall)}
        stages.append(result)
        print(format_stage(result), flush=True)
        print(f"{level}: {interval.describe(stats)}"
              + (" (L2+L3 pooled)" if level == pool.FINAL else "")
              + f" -> {result['decision'].upper()} ({wall / 60:.1f} min)"
              + (f"; guards (judge): {'; '.join(result['verdict']['guards'])}"
                 if result["verdict"]["guards"] else ""), flush=True)
        if result["decision"] == interval.WORSE:
            break
    last = stages[-1]["decision"]
    decision = last if last in (interval.WORSE, interval.BETTER, interval.AMBIGUOUS) else \
        f"not adopted (stopped after {stages[-1]['stage']})"
    print(f"levels -> {decision.upper()}", flush=True)
    return {"clips": "adopt", "staged": True, "decision": decision, "levels": per_level,
            "draw": draw.record(), "stages": stages}


# --- final-check: two builds on the day's L3 -------------------------------------------

def build(spec: str, paths: Paths) -> tuple[Path, str]:
    """(binary, commit) for a binary path or a commit (built once, cached by commit)."""
    if Path(spec).is_file():
        return Path(spec).resolve(), ""
    repo = Path(__file__).resolve().parents[2]
    commit = subprocess.run(["git", "-C", str(repo), "rev-parse", f"{spec}^{{commit}}"],
                            capture_output=True, text=True, check=True).stdout.strip()
    binary = paths.data_root / "builds" / commit[:12] / "nanocodec"
    if binary.is_file():
        return binary, commit
    source = Path(tempfile.mkdtemp(prefix=f"final-check-{commit[:12]}-",
                                   dir=paths.data_root / "work"))
    try:
        archive = subprocess.run(["git", "-C", str(repo), "archive", commit],
                                 capture_output=True, check=True).stdout
        subprocess.run(["tar", "-x", "-C", str(source)], input=archive, check=True)
        target = paths.data_root / "targets" / "final-check"
        subprocess.run(["cargo", "build", "--release", "-j8", "-p", "nc-cli"], cwd=source,
                       env={**os.environ, "CARGO_TARGET_DIR": str(target),
                            "NC_BUILD_COMMIT": commit}, check=True)
        presets = binary.parent / "presets"
        binary.parent.mkdir(parents=True, exist_ok=True)
        shutil.copytree(source / "presets", presets, dirs_exist_ok=True)
        shutil.copy2(target / "release" / "nanocodec", binary)
    finally:
        shutil.rmtree(source, ignore_errors=True)
    return binary, commit


def preset_args(binary: Path, preset: str | None) -> list[str]:
    """--param pairs of `preset` from the build's own presets (repo's for a bare binary)."""
    if not preset:
        return []
    directory = binary.parent / "presets"
    if not directory.is_dir():
        directory = Path(__file__).resolve().parents[2] / "presets"
    values = read_preset(directory / f"{preset}.toml")
    return [f"{k}={v:g}" for k, v in sorted(values.items())]


def final_check(args: argparse.Namespace) -> dict:
    paths = load_paths()
    (old, old_commit), (new, new_commit) = build(args.old, paths), build(args.new, paths)
    report = {"old": args.old, "old_commit": old_commit, "new": args.new,
              "new_commit": new_commit, "preset": args.preset, "codecs": {},
              "build_info": {"old": buildinfo.check(old, "old", measured=False),
                             "new": buildinfo.check(new, "new", measured=False)}}
    for name in args.codecs.split(","):
        codec = Codec(name)
        anchor = Family(f"nanocodec-{codec.value}", codec, old,
                        param_args(preset_args(old, args.preset)), own=True, cqp=False)
        test = Family(f"nanocodec-{codec.value}@candidate", codec, new,
                      param_args(preset_args(new, args.preset)), own=True, cqp=False)
        runner = Runner(paths, GatePolicy(EVALUATION_GATE.value), args.workers, args.over_budget)
        screen_args = argparse.Namespace(frames=args.frames, rotation=args.rotation,
                                         max_level=len(pool.LEVELS), dcpu=None,
                                         k=jreal.K_CPU, all_stages=False)
        print(f"== {codec.value}: {args.old} -> {args.new}", flush=True)
        report["codecs"][codec.value] = run(runner, (anchor, test), paths, screen_args,
                                            (pool.FINAL,))
    return report


def main(argv: list[str] | None = None) -> None:
    parser = argparse.ArgumentParser(prog="python3 -m nceval.levels",
                                     description=__doc__.splitlines()[0])
    sub = parser.add_subparsers(dest="command", required=True)
    f = sub.add_parser("final-check", help="two builds on the day's L3 (bundles, daily)")
    f.add_argument("--old", required=True, help="commit or nanocodec binary (the anchor)")
    f.add_argument("--new", required=True, help="commit or nanocodec binary (the candidate)")
    f.add_argument("--codecs", default="h264,hevc,av1")
    f.add_argument("--preset", help="preset name (each build's own presets/), e.g. h264-fast")
    f.add_argument("--rotation", help="rotation key to reproduce (default: today, UTC)")
    f.add_argument("--frames", type=int, default=DEFAULT_FRAMES)
    f.add_argument("--workers", type=int, default=DEFAULT_WORKERS)
    f.add_argument("--over-budget", action="store_true")
    f.add_argument("--json", help="also write the report here")
    args = parser.parse_args(argv)
    report = final_check(args)
    print(json.dumps({c: {"decision": r["decision"], **r["levels"][pool.FINAL]}
                      for c, r in report["codecs"].items()}, indent=1, default=str))
    if args.json:
        Path(args.json).write_text(json.dumps(report, indent=1, default=str) + "\n")


if __name__ == "__main__":
    main(sys.argv[1:])
