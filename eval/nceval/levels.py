"""The pool levels: L1 quick, L2 adopt, L3 final, on the day's rotating draw.

`nceval.screen` (real mode, `--clips adopt`, the default) runs the levels of
nceval.pool's draw in order, candidate vs anchor in CBR on the ladder:

    level   clips                                       per clip
    quick   L1: the key's chosen set (pool.L1_SETS),    one rung, single-point
            else 24 drawn families, every stratum
    adopt   48 more, disjoint                           single-point
    final   every other pool family (one clip each)     single-point (parameter-only
                                                        changes) or full ladder

Single-point (nceval.singlepoint, owner 2026-11-11): one rung per clip,
priced on the anchor's cached full curve; on recorded screens it predicted
held-out clips better than the full ladder on a quarter of the clips. A
single-point level whose per-clip deltas trend with the rung (the change
reshapes the curve) is re-measured on the full ladder. L3's estimator:
`--final-estimator` (screen) / `--estimator` (final-check); by default
single-point when the arms differ only in parameters (one binary, or
commits with identical crates/), the full ladder for code changes; charts
and structural changes keep the full ladder.

Each level is decided on its own per-clip J deltas (nceval.interval): L1 and
L2 stop only a confidently worse candidate; L3 adopts when the interval
favours it, judged on L3's clips alone. L2 was a full ladder whose rows L3
pooled until 2026-11-15; it is single-point (1 candidate encode per clip
instead of 4, about 4x faster) since the owner found the pipeline too slow,
so L3 no longer pools it.
`--max-level 2` stops after L2 (ranking ideas; not adoption evidence). The
draw (rotation key, clips and start frames) is in the result JSON.

L3 runs with NC_GPU_SLOTS raised to FINAL_GPU_SLOTS unless already set (as
the chart re-scores do: L3 is one long job that keeps the GPU busy).

`python3 -m nceval.levels final-check --old A --new B --codecs h264,av1`
compares two builds (commits or binaries) on the day's L3's long window: by
default a stratified 12-clip subsample at both key shares (`--long-scope
proportionate`, owner 2026-11-28); `--long-scope full`, every long clip at every
key share, for milestones and releases.
"""

from __future__ import annotations

import argparse
import dataclasses
import fcntl
import filecmp
import hashlib
import json
import os
import shutil
import subprocess
import sys
import time
from contextlib import contextmanager
from pathlib import Path

from . import (buildinfo, cloud, decision_cpu, heartbeat, interval, jreal, key_shares, launch,
               levers, pool, singlepoint)
from .cbr import DEFAULT_INTRA_PERIOD, Bench, Family, Point, clip_targets
from .clips import Clip
from .codecs import Codec
from .config import Paths, load_paths
from .encoders.nanocodec import (MEDIUM, OLD_PRESETS_PATH, PRESETS_PATH, param_text,
                                 presets_in, preset_values)
from .gatepolicy import EVALUATION_GATE, GatePolicy
from .realuse import (DEFAULT_FRAMES, DEFAULT_WORKERS, LADDER_KBPS, Runner, Track,
                      add_periodic_pulse, compare, format_stage, one_per_class, param_args,
                      run_step)
from .stages import ALL_FOUR, OUTER_THREE, Stage

RUNGS = {pool.QUICK: OUTER_THREE, pool.ADOPT: ALL_FOUR, pool.FINAL: ALL_FOUR}
#: Level estimators: one rung per clip on the anchor's curve (nceval.singlepoint),
#: or the full ladder.
SINGLE, LADDER, AUTO = "single", "ladder", "auto"
FINAL_GPU_SLOTS = 16
GPU_SLOTS_ENV = "NC_GPU_SLOTS"
#: The long-window L3 (coordinator, 2026-11-13): 150 frames with one key reward
#: an unrepaid first-key loan (the audit's long clips lose 4-9 BD-J points from
#: 150 to 600 frames), so changes to rate, keys, cadence or key-frame quality,
#: and the final check of a preset bundle, decide on the long window
#: (`final_frames`): since 2026-11-22 at every key share (nceval.key_shares: 600 f
#: with a key every 150 f, 900 f with a key every 300 f; `share_level`). L1, L2
#: and study trials stay at 150 frames as cheap rankers. Only the L3 clips with a
#: share's window take part (`long_clips`), from frame 0. LONG_FRAMES and
#: LONG_KEY_SECONDS remain the tuner's long window and the stored results' protocol.
LONG_FRAMES = 600
LONG_KEY_SECONDS = 10.0
#: The long window's scope (owner, 2026-11-28, "proportionate checks"): by default a
#: stratified subsample of the level's long clips at both key shares (the same clips); the whole level's long
#: clips at every key share only for milestones and releases (`--long-scope full`).
#: 2026-11-28: one AV1 key change ran ~850 long encodes per rung over 7 rungs (28 clips at
#: 600 f and 21 at 900 f, both arms, four rungs each), most of a day's box spend.
PROPORTIONATE, FULL = "proportionate", "full"
LONG_SCOPES = (PROPORTIONATE, FULL)
#: The subsample's size (owner: ~10-12 clips, every pool class).
LONG_SUBSAMPLE_CLIPS = 12
#: The proportionate scope's key shares: both (owner, 2026-11-22, still standing: key and
#: rate changes are judged at 1 key in 150 and 1 in 300; coordinator 2026-11-28), on the
#: same subsample clips, cheap at its size.
PROPORTIONATE_PERIODS = key_shares.REQUIRED_PERIODS


def usable(clip: Clip) -> bool:
    """Enough ladder rungs under the clip's 50% cap for a BD-rate."""
    return len(clip_targets(clip, LADDER_KBPS)) >= jreal.BD_MIN_POINTS


def run(runner: Runner, families: tuple[Family, Family], paths: Paths,
        args: argparse.Namespace, levels: tuple[str, ...] | None = None) -> dict:
    """Run the levels in order, stopping at a confident loss; the result fields.

    L1 and L2 are single-point; L3 is single-point when `args.final_estimator`
    says so (small changes), else the full ladder. A single-point level whose deltas
    trend with the rung is re-measured on the full ladder (singlepoint.reshaping).
    `args.final_frames` runs L3 on the long window at every key share
    (`share_level`; `args.key_shares`, default key_shares.KEY_SHARES).
    """
    levels = chosen_levels(args, levels)
    frames = int(args.frames)
    draw = draw_for(paths, args)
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
        long_window = level == pool.FINAL and getattr(args, "final_frames", None)
        if long_window:
            result = share_level(runner, families, draw.levels[level], level, args, draw.key)
            stats = result["interval"]
        else:
            level_args = with_dcpu(args, level_dcpu(args, frames, DEFAULT_INTRA_PERIOD))
            result = measure_level(runner, families, draw.levels[level], frames, level,
                                   estimator_of(level, args), level_args)
            result["frames"] = frames
            if level == pool.FINAL:
                add_periodic_pulse(runner, *families, one_per_class(draw.levels[level]),
                                   frames, result["per_clip"], level)
            if level == pool.FINAL or result["estimator"] == SINGLE:
                result["summary"] = jreal.summarise(result["per_clip"])
                result["verdict"] = jreal.objective(result["summary"], level_args.dcpu, 0.0,
                                                    args.k)
            stats = interval.interval(result["per_clip"], level_args.dcpu, args.k)
            result["interval"] = stats
            result["decision"] = interval.decide(stats, final=level == pool.FINAL)
        pulsing = [g for g in result.get("verdict", {}).get("guards", [])
                   if g.startswith(jreal.PULSE_TERMS)]
        if level == pool.FINAL and "summary" in result:
            print(f"{level}: {pulse_report(result['summary'])}", flush=True)
        if level == pool.FINAL and pulsing:
            # A visible periodic-key pulse fails the screen outright, unlike the other
            # guards (judgement calls): it slipped through as one on 2026-11-15.
            result["decision"] = interval.WORSE
            print(f"{level}: periodic-key pulse: {'; '.join(pulsing)} -> WORSE", flush=True)
        wall = time.monotonic() - started
        per_level[level] = {"decision": result["decision"], "estimator": result["estimator"],
                            **stats, "guards": result["verdict"]["guards"],
                            "wall_seconds": round(wall)}
        stages.append(result)
        if result["estimator"] == LADDER:
            print(format_stage(result), flush=True)
        print(f"{level} ({result['estimator']}): "
              + (key_shares.describe(result["shares"], result["share_decisions"], stats)
                 if long_window else interval.describe(stats))
              + f" -> {result['decision'].upper()} ({wall / 60:.1f} min)"
              + (f"; guards (judge): {'; '.join(result['verdict']['guards'])}"
                 if result["verdict"]["guards"] else ""), flush=True)
        if result["decision"] == interval.WORSE:
            break
    last = stages[-1]["decision"]
    decision = last if last in (interval.WORSE, interval.BETTER, interval.AMBIGUOUS,
                                interval.NEUTRAL) else \
        f"not adopted (stopped after {stages[-1]['stage']})"
    print(f"levels -> {decision.upper()}", flush=True)
    return {"clips": "adopt", "staged": True, "decision": decision, "levels": per_level,
            "draw": draw.record(), "stages": stages}


def chosen_levels(args: argparse.Namespace, levels: tuple[str, ...] | None = None
                  ) -> tuple[str, ...]:
    """The levels a run measures: `levels`, else args.levels, else up to args.max_level."""
    return levels or getattr(args, "levels", None) or pool.LEVELS[:args.max_level]


def draw_for(paths: Paths, args: argparse.Namespace) -> pool.Draw:
    """The pool draw the levels run on (args.rotation, else today's)."""
    return pool.draw(pool.load_pool(paths, usable), pool.rotation_key(args.rotation),
                     int(args.frames))


def rejudge(result: dict, cpu: decision_cpu.Charge, k: float) -> dict:
    """A recorded levels run (`run`'s result) judged again with `cpu`, the CPU measured
    on its own encodes, at weight `k`: its per-clip quality rows as recorded, each level
    (and each key share of a long-window level) charged its own group's dCPU, decided as
    `run` decides (a periodic-key pulse stays WORSE). Levels after one now WORSE are
    reported but would not have run. A long-window level whose later shares were not
    coded (`settled_worse`) and that is no longer WORSE is AMBIGUOUS, with
    `shares_missing`: it needs those shares measured. Returns {"levels": {level: {...}}, "decision"}."""
    stages = {s["stage"]: s for s in result["stages"]}
    out, decision = {}, None
    for level, recorded in result["levels"].items():
        stage, final = stages[level], level == pool.FINAL
        shares = stage.get("share_results")
        if shares:
            per_share = {int(p): interval.interval(r["per_clip"], cpu.dcpu(r["frames"],
                                                                         int(p)), k)
                         for p, r in shares.items()}
            choice, stats, by_share = key_shares.judge(per_share, final)
            stats = {**stats, "shares": {p: {**s, "decision": by_share[p]}
                                         for p, s in per_share.items()}}
        else:
            stats = interval.interval(stage["per_clip"], cpu.dcpu(
                stage.get("frames") or int(result["frames"]), DEFAULT_INTRA_PERIOD), k)
            choice = interval.decide(stats, final)
        if final and any(g.startswith(jreal.PULSE_TERMS) for g in recorded.get("guards", [])):
            choice = interval.WORSE
        missing = stage.get("shares_skipped") or []
        if missing and choice != interval.WORSE:
            # the run stopped coding shares once it was WORSE (`settled_worse`); with
            # this CPU it is not, and the shares never measured could decide it
            choice = interval.AMBIGUOUS
            stats = {**stats, "shares_missing": missing}
        out[level] = {**stats, "decision": choice, "recorded": recorded["decision"],
                      "after_worse": decision == interval.WORSE}
        decision = choice if decision != interval.WORSE else decision
    return {"levels": out, "decision": decision, "k": k, "cpu": decision_cpu.record(cpu)}


def pulse_report(summary: dict) -> str:
    """The periodic-key pulse as the guard judges it (key-attributed) and its parts:
    the raw |pulse| change and the keys' and the P frames' own changes (balanced, dB)."""
    parts = []
    for term in jreal.PULSE_TERMS:
        names = jreal.pulse_companions(term)
        value = lambda name: (summary.get(name) or {}).get("balanced")
        if value(term) is None:
            continue
        fmt = lambda v: "n/a" if v is None else f"{v:+.2f}"
        window = "10 s keys" if "long" in term else "2 s keys"
        parts.append(f"{window}: guarded (key-attributed) {fmt(value(term))} dB, raw |pulse| "
                     f"{fmt(value(names['raw']))}, key {fmt(value(names['key']))}, P frames "
                     f"before keys {fmt(value(names['pre_key']))}")
    return "periodic-key pulse " + ("; ".join(parts) if parts else "not measured")


def long_clips(clips: list[Clip], frames: int) -> list[Clip]:
    """The level's clips long enough for the long window, measured from frame 0.

    A rotated start or a shorter source would end the clip early (the encoder
    then refuses the point, which silently shrank the first long L3s to the
    clips that happened to fit); only about a third of the pool has 600 frames.
    """
    return [dataclasses.replace(c, start_frame=0) for c in clips if c.frames >= frames]


def long_scope(args: argparse.Namespace) -> str:
    """The long window's scope: `args.long_scope`; FULL for a caller that predates it."""
    return getattr(args, "long_scope", None) or FULL


def long_shares(args: argparse.Namespace) -> list[key_shares.KeyShare]:
    """The long window's key shares: `--key-shares` when given (the owner minimum of both
    shares is enforced only in the full scope), else every share (FULL) or the shares
    of PROPORTIONATE_PERIODS."""
    text = getattr(args, "key_shares", None)
    if long_scope(args) == FULL:
        return key_shares.parse_periods(text)
    periods = [int(v) for v in text.split(",")] if text else PROPORTIONATE_PERIODS
    return [key_shares.KeyShare(p) for p in sorted(set(periods))]


def stratified_subsample(clips: list[Clip], size: int, key: str) -> list[Clip]:
    """Up to `size` of `clips`, dealt round-robin over their content classes (every class
    once before any twice), the classes and each class's members in an order drawn from the
    rotation `key`: the day's rotating draw picks them, never an agent."""
    rank = lambda name: hashlib.sha256(f"long-subsample\0{key}\0{name}".encode()).digest()
    by_class: dict[str, list[Clip]] = {}
    for clip in sorted(clips, key=lambda c: rank(c.name)):
        by_class.setdefault(clip.content_class, []).append(clip)
    order = sorted(by_class, key=rank)
    chosen: list[Clip] = []
    while len(chosen) < size and any(by_class.values()):
        for name in order:
            if by_class[name] and len(chosen) < size:
                chosen.append(by_class[name].pop(0))
    return sorted(chosen, key=lambda c: (c.content_class, c.name))


def share_clips(drawn: list[Clip], share: key_shares.KeyShare, args: argparse.Namespace,
                key: str) -> list[Clip]:
    """The clips the long window codes at `share`: the level's clips long enough for its
    window (`long_clips`), all of them (FULL), or one stratified subsample of the clips long
    enough for every share's window, the same clips at each share (so the shares compare
    the same content)."""
    if long_scope(args) == FULL:
        return long_clips(drawn, share.window)
    longest = max(s.window for s in long_shares(args))
    return stratified_subsample(long_clips(drawn, longest), LONG_SUBSAMPLE_CLIPS, key)


def long_window_clips(drawn: list[Clip], args: argparse.Namespace, key: str) -> list[Clip]:
    """Every clip the long window codes over its key shares (its periodic-key pulse passes
    take theirs from the same clips): what a box running it needs."""
    chosen = {c.name: c for share in long_shares(args) for c in share_clips(drawn, share, args, key)}
    return sorted(chosen.values(), key=lambda c: c.name)


def estimator_of(level: str, args: argparse.Namespace) -> str:
    """L1 and L2 single-point; L3 as `args.final_estimator` (default ladder)."""
    if level in (pool.QUICK, pool.ADOPT):
        return SINGLE
    if level == pool.FINAL:
        return getattr(args, "final_estimator", None) or LADDER
    return LADDER


def level_dcpu(args: argparse.Namespace, frames: int, intra: int) -> float | None:
    """The CPU change charged to a level coding `frames` frames with a key every `intra`:
    from `args.cpu` (a decision_cpu.Charge, measured on this decision's own encodes), for
    exactly that group; None without one (quality only)."""
    charge = getattr(args, "cpu", None)
    return None if charge is None else charge.dcpu(frames, intra)


def with_dcpu(args: argparse.Namespace, dcpu: float | None) -> argparse.Namespace:
    """`args` with this level's CPU change as `dcpu` (what the stage code charges)."""
    return argparse.Namespace(**{**vars(args), "dcpu": dcpu})


def share_dcpu(args: argparse.Namespace, share: key_shares.KeyShare) -> float | None:
    """The CPU change at `share`: its own group of `args.cpu` (level_dcpu)."""
    return level_dcpu(args, share.window, share.period)


def share_level(runner: Runner, families: tuple[Family, Family], drawn: list[Clip],
                level: str, args: argparse.Namespace, key: str) -> dict:
    """The long-window level at its key shares (`long_shares`; nceval.key_shares): per
    share the clips with its window from frame 0 (`share_clips`: by default the draw `key`'s
    stratified subsample), a key every share period, its J + k dCPU at
    that share's CPU; decided WORSE if any share is, else on the shares' mean. Once a
    share settles the level WORSE (`settled_worse`) the later shares are not coded: a
    replay of the 106 stored train final checks with both shares (2026-11-24) found 5
    settled by the first share, each WORSE in the end, so this saves only the later
    shares' encodes and scores in those runs and never changes a decision."""
    chosen = long_shares(args)
    per_share, results, skipped = {}, {}, []
    for share in chosen:
        if any(settled_worse(r, level) for r in results.values()):
            # A share decided WORSE, or the periodic-key pulse (measured with the first
            # share), already makes the level WORSE (key_shares.judge, `run`): the rest
            # cannot change the decision, so they are not coded.
            skipped.append(share.period)
            print(f"{level}: key share {share.describe()} not measured: the level is "
                  f"already WORSE", flush=True)
            continue
        clips = share_clips(drawn, share, args, key)
        print(f"{level}: key share {share.describe()} on {len(clips)} of the {len(drawn)} "
              f"clips ({long_scope(args)} scope: "
              f"{len(long_clips(drawn, share.window))} have {share.window} frames)", flush=True)
        dcpu = share_dcpu(args, share)
        result = measure_level(runner, families, clips, share.window, level,
                               estimator_of(level, args), with_dcpu(args, dcpu),
                               key_frames=share.period)
        if share is chosen[0]:
            # the periodic-key pulse passes are their own measurement, once per level
            add_periodic_pulse(runner, *families, one_per_class(clips), int(args.frames),
                               result["per_clip"], level)
        result["summary"] = jreal.summarise(result["per_clip"])
        result["verdict"] = jreal.objective(result["summary"], dcpu, 0.0, args.k)
        result.update(frames=share.window, key_period=share.period, dcpu=dcpu,
                      interval=interval.interval(result["per_clip"], dcpu, args.k))
        results[share.period], per_share[share.period] = result, result["interval"]
    decision, combined, decisions = key_shares.judge(per_share, final=level == pool.FINAL)
    first = results[chosen[0].period]
    guards = sorted({g for r in results.values() for g in r["verdict"]["guards"]})
    # the level's rows are the first share's (pulse included); every share is kept
    return {**first, "verdict": {**first["verdict"], "guards": guards}, "interval": combined,
            "decision": decision, "shares": per_share, "share_decisions": decisions,
            "share_results": {p: {k: v for k, v in r.items() if k != "stage"}
                              for p, r in results.items()},
            "shares_skipped": skipped}


def settled_worse(result: dict, level: str) -> bool:
    """Whether one measured share already decides the long-window level WORSE: its own
    interval says WORSE (key_shares.judge: any WORSE share is the level's verdict) or
    its periodic-key pulse guard tripped (`run` fails the level on it)."""
    if interval.decide(result["interval"], final=level == pool.FINAL) == interval.WORSE:
        return True
    return level == pool.FINAL and any(g.startswith(jreal.PULSE_TERMS)
                                       for g in result["verdict"]["guards"])


def measure_level(runner: Runner, families: tuple[Family, Family], clips: list[Clip],
                  frames: int, level: str, estimator: str, args: argparse.Namespace,
                  key_frames: int | None = None) -> dict:
    """One level's per-clip rows ({"stage", "estimator", "per_clip", ...}); `key_frames`
    sets a key period (a key share of the long-window L3), else one key."""
    if estimator == SINGLE:
        rows = singlepoint.single_points(runner, *families, clips,
                                         singlepoint.assign_rungs(clips), frames,
                                         budgeted=True, key_frames=key_frames)
        change, t_value = singlepoint.rung_trend(rows)
        if not singlepoint.reshaping(rows):
            return {"stage": level, "estimator": SINGLE, "per_clip": rows,
                    "rung_trend": [change, t_value]}
        print(f"{level}: single-point deltas trend with the rung ({change:+.2f}% over the "
              f"ladder, t {t_value:+.1f}): the change reshapes the curve, full ladder",
              flush=True)
    if key_frames:
        curves = runner.measure(f"{level} long window", list(families), clips, frames,
                                key_frames=key_frames)
        rows = compare(curves, families[0].name, families[1].name, clips, paired=True)
        summary = jreal.summarise(rows)
        return {"stage": level, "estimator": LADDER, "sigma": 0.0, "frames": frames,
                "per_clip": rows, "summary": summary,
                "verdict": jreal.objective(summary, args.dcpu, 0.0, args.k)}
    track = Track(level, clips, None, [])
    run_step(runner, families, [(track, Stage(level, None, RUNGS[level], 0.0))], frames, True,
             args, early_stop=False, announce=False)
    return {**track.stages[-1], "estimator": LADDER}


def quality_jobs(runner: Runner, test: Family, draw: pool.Draw, chosen: tuple[str, ...],
                 args: argparse.Namespace) -> list[tuple[Bench, Point]]:
    """The candidate's encodes `run` measures at the `chosen` levels of `draw`: the source
    of the decision's CPU plan (nceval.decision_cpu). Each branch is the one
    measure_level / share_level takes; tests/test_decision_cpu.py checks they agree."""
    jobs = []
    for level in chosen:
        clips = draw.levels[level]
        if not clips:
            continue
        if level == pool.FINAL and getattr(args, "final_frames", None):
            for share in long_shares(args):
                jobs += level_points(runner, test, share_clips(clips, share, args, draw.key),
                                     share.window, level, args, share.period)
        else:
            jobs += level_points(runner, test, clips, int(args.frames), level, args)
    return jobs


def level_points(runner: Runner, test: Family, clips: list[Clip], frames: int, level: str,
                 args: argparse.Namespace, key_frames: int | None = None
                 ) -> list[tuple[Bench, Point]]:
    """The candidate's points of one level (or one key share of it), as measure_level
    codes them: one assigned rung per clip (single-point), else the level's rungs."""
    if estimator_of(level, args) == SINGLE:
        ladder = singlepoint.rung_ladder(singlepoint.assign_rungs(clips))
        return runner.points([test], clips, frames, None, ladder=ladder, key_frames=key_frames)
    if key_frames:
        return runner.points([test], clips, frames, None, key_frames=key_frames)
    return runner.points([test], clips, frames, RUNGS[level])


# --- final-check: two builds on the day's L3 -------------------------------------------

#: What decides whether two commits' arms can differ: the encoder's sources and presets.
# (`presets`: where the preset files were before they moved into crates/nc-encoder.)
CODE_INPUTS = ("crates", "presets")


def build(spec: str, paths: Paths, role: str) -> tuple[Path, str]:
    """(binary, commit) for a binary path or a commit (built once, cached by commit).

    A commit is built in `role`'s own git worktree and target dir (one per arm,
    so each stays incremental against itself): `git checkout` rewrites only the
    files that changed, with fresh mtimes, so cargo's freshness check is right.
    (Builds from a `git archive` into one shared target dir kept the commit
    time as every file's mtime, and cargo reused the previous commit's
    binary: a VP9 final check came out at exactly +0.00%.) Every binary,
    cached or new, must say it is `commit` (nanocodec --version)."""
    if Path(spec).is_file():
        return Path(spec).resolve(), ""
    repo = Path(__file__).resolve().parents[2]
    commit = git(repo, "rev-parse", f"{spec}^{{commit}}")
    binary = paths.data_root / "builds" / commit[:12] / "nanocodec"
    if binary.is_file():
        problem = buildinfo.stamp_problem(buildinfo.info_of(binary), commit)
        if problem is None:
            return binary, commit
        print(f"cached build {binary} is unusable ({problem}): rebuilding", flush=True)
    tree = paths.data_root / "worktrees" / f"final-check-{role}"
    target = paths.data_root / "targets" / f"final-check-{role}"
    with tree_lock(tree):
        if not (tree / ".git").exists():
            git(repo, "worktree", "add", "--detach", str(tree), commit)
        git(tree, "checkout", "-q", "--detach", commit)
        built = cargo_build(tree, target)
        buildinfo.verify_built(built, commit)
        presets = binary.parent / "presets"
        shutil.rmtree(presets, ignore_errors=True)
        shutil.copytree(presets_in(tree), presets)
        partial = binary.with_name(binary.name + ".partial")
        shutil.copy2(built, partial)
        partial.rename(binary)  # present means complete
    buildinfo.verify_built(binary, commit)
    return binary, commit


def cargo_build(tree: Path, target: Path) -> Path:
    """The release CLI of `tree`, built into `target`."""
    subprocess.run(["cargo", "build", "--release", "-j8", "--bin", "nanocodec"], cwd=tree,
                   env={**os.environ, "CARGO_TARGET_DIR": str(target),
                        "PATH": f"{Path.home() / '.cargo/bin'}:{os.environ['PATH']}"},
                   check=True)
    return target / "release" / "nanocodec"


@contextmanager
def tree_lock(tree: Path):
    """One final check at a time checks out and builds in a role's tree."""
    tree.parent.mkdir(parents=True, exist_ok=True)
    with tree.with_name(tree.name + ".lock").open("w") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        yield


def git(cwd: Path, *args: str) -> str:
    return subprocess.run(["git", "-C", str(cwd), *args], capture_output=True, text=True,
                          check=True).stdout.strip()


def same_code(old_commit: str, new_commit: str) -> bool:
    """Whether two commits have identical crates/ and presets/ trees."""
    if not (old_commit and new_commit):
        return False
    repo = Path(__file__).resolve().parents[2]
    return not git(repo, "diff", "--name-only", old_commit, new_commit, "--", *CODE_INPUTS)


def final_estimator(choice: str, old_commit: str, new_commit: str) -> str:
    """The L3 estimator: `choice`, or for "auto" single-point when only presets differ
    (a parameter-only change: the encoder's sources are identical), else the ladder."""
    if choice != AUTO:
        return choice
    if not (old_commit and new_commit):
        return LADDER
    repo = Path(__file__).resolve().parents[2]
    changed = git(repo, "diff", "--name-only", old_commit, new_commit, "--", "crates",
                  f":(exclude){PRESETS_PATH}")
    return LADDER if changed else SINGLE


def no_change_reason(old: tuple[Path, str], new: tuple[Path, str],
                     presets_differ: bool = False) -> str | None:
    """Why the two arms cannot differ (None: they can); SystemExit when the arms'
    binaries are byte-identical although their code differs (a stale build).
    Byte-identical binaries are a legitimate preset-only comparison when the
    arms' resolved preset files differ (`presets_differ`): one binary, two
    presets/ dirs (an agent once appended a NUL byte to a copy to get past this)."""
    (old_binary, old_commit), (new_binary, new_commit) = old, new
    if same_code(old_commit, new_commit):
        return f"no code change: {old_commit[:12]} and {new_commit[:12]} have identical " \
               f"{' and '.join(f'{p}/' for p in CODE_INPUTS)}"
    if filecmp.cmp(old_binary, new_binary, shallow=False) and not presets_differ:
        raise SystemExit(f"old {old_binary} and new {new_binary} are byte-identical, but "
                         f"their code differs (or is unknown) and so do not their presets: "
                         f"one is a stale build; refusing to compare them (a preset-only "
                         f"comparison: a non-medium --preset and a different presets/ beside "
                         f"each binary)")
    return None


def presets_of(binary: Path, paths: Paths) -> Path:
    """The preset files `binary` was built with: the presets/ beside it (every
    final-check build has one), else its build commit's (`--version`), exported
    from git once into the builds cache. Never the repo's: two bare binaries
    then both read today's files, and a preset change compared identical
    presets (an agent's final check came out at J exactly 0.00 %, 2026-11-16).
    SystemExit when the build's presets cannot be known."""
    beside = binary.parent / "presets"
    if beside.is_dir():
        return beside
    info = buildinfo.info_of(binary)
    if not info["commit"] or info["dirty"]:
        raise SystemExit(
            f"{binary}: cannot tell which presets it was built with: there is no presets/ "
            f"beside it and its --version ({info['version']!r}) is not a clean commit. Give "
            f"final-check a commit instead, or put that build's presets/ beside the binary")
    cached = paths.data_root / "builds" / info["commit"][:12] / "presets"
    if not cached.is_dir():
        export_presets(info["commit"], cached)
    return cached


def export_presets(commit: str, destination: Path) -> None:
    """`commit`'s preset directory (either layout) into `destination`, from git."""
    repo = Path(__file__).resolve().parents[2]
    for source in (PRESETS_PATH, OLD_PRESETS_PATH):
        listed = subprocess.run(["git", "-C", str(repo), "ls-tree", "-d", commit, source],
                                capture_output=True, text=True)
        if listed.returncode == 0 and listed.stdout.strip():
            break
    else:
        raise SystemExit(f"commit {commit}: no preset directory in git (is the commit in "
                         f"this repository?)")
    partial = destination.with_name(destination.name + ".partial")
    shutil.rmtree(partial, ignore_errors=True)
    partial.mkdir(parents=True)
    archive = subprocess.run(["git", "-C", str(repo), "archive", "--format=tar", commit, source],
                             capture_output=True, check=True)
    subprocess.run(["tar", "-x", "-C", str(partial)], input=archive.stdout, check=True)
    (partial / source).rename(destination)
    shutil.rmtree(partial)


def same_tree(a: Path, b: Path) -> bool:
    """Whether two directories hold the same files with the same contents."""
    compared = filecmp.dircmp(a, b)
    if compared.left_only or compared.right_only or compared.funny_files:
        return False
    _, mismatch, errors = filecmp.cmpfiles(a, b, compared.common_files, shallow=False)
    return not mismatch and not errors and all(
        same_tree(a / d, b / d) for d in compared.common_dirs)


def check_presets(old: tuple[Path, Path], new: tuple[Path, Path], allow_same: bool) -> str | None:
    """Refuse two arms whose binaries differ but whose resolved preset files are
    identical, unless both builds are clean commits whose presets git says are
    the same (a code-only change) or `allow_same`. Returns a note for the report."""
    (old_binary, old_presets), (new_binary, new_presets) = old, new
    if not same_tree(old_presets, new_presets):
        return None
    note = f"identical preset files ({old_presets} and {new_presets}): only code differs"
    commits = [buildinfo.info_of(b) for b in (old_binary, new_binary)]
    if all(c["commit"] and not c["dirty"] for c in commits):
        repo = Path(__file__).resolve().parents[2]
        changed = git(repo, "diff", "--name-only", commits[0]["commit"], commits[1]["commit"],
                      "--", PRESETS_PATH, OLD_PRESETS_PATH)
        if not changed:
            return note
        raise SystemExit(f"the builds' commits change presets ({changed.split()[0]}...), but the "
                         f"resolved preset files are identical: {note}; refusing to compare")
    if allow_same:
        return note
    raise SystemExit(f"{note}, and the builds are not clean commits, so a preset change cannot "
                     f"be told from a stale preset copy. Pass --allow-same-presets for a "
                     f"code-only change")


def preset_args(presets: Path | None, codec: Codec, preset: str | None) -> list[str]:
    """--param pairs of `codec`'s `preset` from a build's own preset files (none for medium)."""
    if presets is None:
        return []
    values = preset_values(presets, codec, preset)
    return [f"{k}={param_text(v)}" for k, v in sorted(values.items())]


def add_long_scope(parser: argparse.ArgumentParser) -> None:
    """`--long-scope`, for every command that runs the long window."""
    parser.add_argument("--long-scope", choices=LONG_SCOPES, default=PROPORTIONATE,
                        help=f"the long window: {PROPORTIONATE} (default: a stratified "
                             f"{LONG_SUBSAMPLE_CLIPS}-clip subsample at both key shares, owner "
                             f"2026-11-28) or {FULL} (every long clip at every key share: "
                             f"milestones and releases only)")


def final_check(args: argparse.Namespace) -> dict:
    paths = load_paths()
    (old, old_commit), (new, new_commit) = arms = (build(args.old, paths, "old"),
                                                   build(args.new, paths, "new"))
    report = {"old": args.old, "old_commit": old_commit, "new": args.new,
              "new_commit": new_commit, "preset": args.preset, "codecs": {},
              "build_info": {"old": buildinfo.check(old, "old", measured=False),
                             "new": buildinfo.check(new, "new", measured=False)}}
    estimator = final_estimator(args.estimator, old_commit, new_commit)
    report["estimator"] = estimator
    print(f"L3 estimator: {estimator}", flush=True)
    old_presets = new_presets = None
    if args.preset and args.preset != MEDIUM:  # medium (the Default) reads no preset file
        old_presets, new_presets = presets_of(old, paths), presets_of(new, paths)
        report["presets"] = {"old": str(old_presets), "new": str(new_presets)}
    presets_differ = old_presets is not None and not same_tree(old_presets, new_presets)
    unchanged = no_change_reason(*arms, presets_differ=presets_differ)
    if unchanged:
        print(unchanged, flush=True)
        report["no_change"] = unchanged
        return report
    if old_presets is not None:
        note = check_presets((old, old_presets), (new, new_presets), args.allow_same_presets)
        if note:
            print(note, flush=True)
            report["presets"]["note"] = note
    for name in args.codecs.split(","):
        codec = Codec(name)
        anchor = Family(f"nanocodec-{codec.value}", codec, old,
                        param_args(preset_args(old_presets, codec, args.preset)), own=True, cqp=False)
        test = Family(f"nanocodec-{codec.value}@candidate", codec, new,
                      param_args(preset_args(new_presets, codec, args.preset)), own=True, cqp=False)
        # XPSNR is recorded (reported beside J, never part of the decision)
        runner = Runner(paths, GatePolicy(EVALUATION_GATE.value), args.workers, args.over_budget,
                        xpsnr=True)
        screen_args = argparse.Namespace(frames=args.frames, rotation=args.rotation,
                                         max_level=len(pool.LEVELS), dcpu=None,
                                         k=jreal.K_CPU, all_stages=False,
                                         final_estimator=estimator,
                                         final_frames=args.final_frames or None,
                                         key_shares=args.key_shares,
                                         long_scope=args.long_scope)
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
    f.add_argument("--preset", help="ladder preset stem for every codec (each build's own presets/<codec>/), "
                   "e.g. fast; default medium")
    f.add_argument("--rotation", help="rotation key to reproduce (default: today, UTC)")
    f.add_argument("--frames", type=int, default=DEFAULT_FRAMES)
    f.add_argument("--final-frames", type=int, default=LONG_FRAMES,
                   help="non-zero: the bundle's L3 on the long window at every key share "
                        "(nceval.key_shares; 0: --frames, "
                        "one key)")
    f.add_argument("--key-shares", help="key periods in frames of the long window "
                   "(default: 150,300 in both scopes, "
                   "nceval.key_shares, which must include both)")
    add_long_scope(f)
    f.add_argument("--workers", type=int, default=DEFAULT_WORKERS)
    f.add_argument("--over-budget", action="store_true")
    f.add_argument("--estimator", choices=(AUTO, SINGLE, LADDER), default=AUTO,
                   help="L3 per clip: single (one rung on the anchor's curve; small changes), "
                        "ladder (full ladder; structural changes, charts) or auto (single "
                        "when only presets differ)")
    f.add_argument("--allow-same-presets", action="store_true",
                   help="accept identical preset files for builds that are not clean commits "
                        "(a code-only change)")
    f.add_argument("--json", help="also write the report here")
    f.add_argument("--local", action="store_true",
                   help="measure here (default: a warm rented box, nceval.cloud)")
    launch.add_arguments(f)
    parser.parse_args(argv)
    raise SystemExit("refused: final-check judged bundles on the packed, untimed pool screens "
                     "and is retired (owner, 2026-11-28: one acceptance path, quality and CPU "
                     "from the same timed encodes on both chips): python3 -m nceval.quick "
                     "--codec C --preset P --param a=1 ... (tools/bench/devscreen.py)")
    args = parser.parse_args(argv)
    launch.adopt(args.justify)
    if not cloud.runs_here(args.local):
        cloud.offload("nceval.levels", list(argv if argv is not None else sys.argv[1:]),
                      args.json, cloud.default_json("final-check"))
    report = final_check(args)
    print(json.dumps({c: {"decision": r["decision"], **r["levels"][pool.FINAL]}
                      for c, r in report["codecs"].items()}, indent=1, default=str))
    if args.json:
        Path(args.json).write_text(json.dumps(report, indent=1, default=str) + "\n")
    levers.record(levers.final_check_rows(json.loads(json.dumps(report, default=str)),
                                          args.json or "nceval.levels final-check"),
                  "nceval.levels final-check")


if __name__ == "__main__":
    with heartbeat.current():
        main(sys.argv[1:])
