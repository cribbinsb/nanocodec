"""Preset studies on the current protocol: J_real vs CPU, broad pool clips, L3-checked finalists.

One study tunes at most MAX_PARAMS registered parameters (`nanocodec
params`) of one codec preset with Optuna's multi-objective TPE and keeps the
Pareto front of two objectives, both minimised, both relative to the preset:

  1. J: J_real quality (PSNR-YUV, VMAF v1 and MS-SSIM on every frame, GPU
     metrics, equal thirds; nceval.jreal), class-balanced over the study's
     clips, from the same streamed CBR points as `nceval.screen`
     (nceval.realuse Runner);
  2. CPU: x86 callgrind instructions per frame on nceval.tune.COST_CLIPS (key
     + 12 P frames at fixed QP, amortised over the 300-frame key period),
     as a ratio: exact and cheap on a loaded machine.

Overfitting is the main risk of tuning on a fixed clip set (owner,
2026-11-11), so the protocol trades depth for breadth:

  - Breadth: TRIAL_CLIPS clips, each coded at ONE ladder rung (rungs
    cycled low to high over the set, fixed per study). The candidate's point
    becomes an equivalent rate delta on the anchor's cached full curve
    (jreal.point_quality: BD-rate's idea at one point, per metric, averaged
    as J_real does). On recorded screens one rung on four times as many
    clips predicted a disjoint clip set's full-ladder J better than the
    full ladder on a quarter of the clips (docs/handoff/tuning.md).
  - Curve-reshaping guard: a trial whose per-clip delta trends with the
    rung (slope over the ladder > RESHAPE_PCT at |t| > RESHAPE_T) changes
    the curve's shape, which one point per clip cannot see; it is
    escalated to the full ladder on its first LADDER_CLIPS clips, and that
    full-ladder J (BD, Q_full and Q_low) is its value (`fidelity` "ladder").
  - Trust region: each parameter's domain starts around the preset value
    (trust_region; an explicit `low high` in the space file wins) and is
    widened only when the front presses on an edge. The first trial is the
    preset; the other start-up trials each move a third of the parameters
    (sparse_moves), TPE takes over after TPE_STARTUP_TRIALS.
  - Re-checks: every RECHECK_EVERY trials the front is re-measured on the
    study's fresh clips (never trial clips); a point whose gain shrinks by
    more than half is dropped from the front.
  - L3 and the overfit gap: finalists are judged on L3 of the study's
    draw (disjoint from every study clip), and each finalist's trial J vs
    L3 J is reported; a study whose L3 gains are under half its trial gains
    is marked distrusted.
  - Agreement: `--half a|b` gives two studies disjoint clip halves (each
    re-checks on the other's); `agree` proposes only the parameter moves
    both studies' best points make in the same direction, after its own L3.

Clips. From the pool draw of the study's rotation key (nceval.pool,
default today): the train-split families of its L1 and L2 levels, taken
round-robin over strata; the first TRIAL_CLIPS are the trial set, the rest
the re-check set (with --half, alternate clips). L3 of the same key is
every other family, so finalists are checked on clips the study never
saw; TEST and adv12 never enter the pool.

Multi-fidelity inside the objective (Optuna's pruners do not support
multi-objective studies): stage 1 is the first STAGE_1_CLIPS trial clips
(while callgrind runs); a trial whose stage-1 J is a confident loss
(nceval.interval lower bound above +STOP_LOWER_PCT), or whose lower bound
is worse than a front point that costs no more CPU, stops there with its
stage-1 values, marked `fidelity` 1. Values rather than an infeasible flag:
both put the trial in TPE's "bad" density, but values keep its order
among bad trials and leave the constraint model to the real guards. Only
fidelity 2 and "ladder" trials enter the front.

J_real's class guard and the buffer guard are Optuna constraints; worst-1 %,
flicker and pulse guards are full-curve terms left to L3.

Finalists: the top FINALISTS of the front by J + k * dCPU (k: --k, J_real's
K_CPU by default; 0.1 for Default quality arms), among those that beat the
preset on it (score < 0), get a Jetson cost
(nceval.jetson; 2:1 over x86) and L3 (nceval.levels, full ladder, candidate
vs preset, J with that combined dCPU); only BETTER passes. Nothing lands
automatically: `write-presets` writes candidate preset files and a report
(front plot, finalist table with the overfit gap) for review.

Studies live in $NC_DATA_ROOT/tuning/<study>.sqlite (Optuna RDB storage;
rerun the same `search` command to resume). Points are streamed and cached
(no YUV files); CPU and GPU slots are machine-wide (nceval.slots).

    python3 -m nceval.tune search --study av1-fast-1 --codec av1 --preset av1-fast \\
        --binary BIN --commit C --space tune_spaces/av1-fast.txt --trials 100
    python3 -m nceval.tune front --study av1-fast-1
    python3 -m nceval.tune finalists --study av1-fast-1      # search runs it at the end
    python3 -m nceval.tune write-presets --study av1-fast-1
    python3 -m nceval.tune agree --studies av1-fast-a,av1-fast-b
"""

from __future__ import annotations

import argparse
import hashlib
import json
import math
import random
import tempfile
import threading
import time
from concurrent.futures import ThreadPoolExecutor
from dataclasses import replace
from pathlib import Path

import numpy as np
import optuna

from . import interval, jetson, jreal, levels, pool, realuse, slots
from .cbr import DEFAULT_INTRA_PERIOD, Family, clip_targets
from .clips import Clip
from .codecs import Codec
from .config import load_paths
from .encoders.nanocodec import read_preset
from .fingerprint import measurement_fingerprint
from .gatepolicy import EVALUATION_GATE, file_sha256
from .tune import (QUANTIZERS, REPO_ROOT, TUNING_DIR, instruction_cost,
                   serialize_trial_acquisition, specs_of, study_storage)

PROTOCOL = "pool-jreal-2"
FRAMES = realuse.DEFAULT_FRAMES
TRIAL_CLIPS = 32
STAGE_1_CLIPS = 16
RECHECK_CLIPS = 16
LADDER_CLIPS = 12
MAX_PARAMS = 15
TRUST_FRACTION = 0.15
TRUST_FACTOR = 2.0
#: A domain edge the front comes within this share of the domain's width of
#: is widened by the domain's half-width (up to the registered limit).
EDGE_FRACTION = 0.1
RECHECK_EVERY = 25
#: Re-check: a gain that shrinks by more than this share is dropped.
RECHECK_SHRINK = 0.5
#: Curve-reshaping guard: J change over the ladder (percent) and its t-value.
RESHAPE_PCT = 1.0
RESHAPE_T = 2.5
#: L3 gains under this share of the trial gains mark a study distrusted.
TRUST_GAIN_SHARE = 0.5
#: Agreement: a move smaller than this share of the domain width is no move.
AGREE_MIN_MOVE = 0.02
FINALISTS = 5
PARALLEL_TRIALS = 2
MAX_WORKERS = 8
JETSON_WEIGHT = 2.0
TPE_STARTUP_TRIALS = 10
#: Share of the parameters each start-up trial moves (sparse_moves).
SPARSE_SHARE = 1 / 3
LADDER_RUNGS = len(realuse.LADDER_KBPS)
FIDELITY_ATTR = "fidelity"
CONSTRAINT_ATTR = "constraint"
FULL, LADDER, STOPPED = 2, "ladder", 1


# --- search space -------------------------------------------------------------------

def read_space(text: str, specs: dict[str, tuple[float, float, float]],
               preset: dict[str, float]) -> dict[str, dict]:
    """Domains from `name [low high] [int|log]` lines; without bounds, the trust
    region around the preset value."""
    domains = {}
    for number, raw in enumerate(text.splitlines(), 1):
        words = raw.split("#")[0].split()
        if not words:
            continue
        name, rest = words[0], words[1:]
        if name not in specs:
            raise SystemExit(f"space line {number}: unknown parameter {name}")
        default, reg_low, reg_high = specs[name]
        kind = rest.pop() if rest and rest[-1] in ("int", "log") else "float"
        if rest:
            if len(rest) != 2:
                raise SystemExit(f"space line {number}: expected `name [low high] [int|log]`")
            low, high = float(rest[0]), float(rest[1])
        else:
            low, high = trust_region(preset.get(name, default), reg_low, reg_high, kind)
        if not reg_low <= low <= high <= reg_high:
            raise SystemExit(f"space line {number}: {name} [{low:g}, {high:g}] is outside "
                             f"its registered range [{reg_low:g}, {reg_high:g}]")
        if kind == "log" and low <= 0:
            raise SystemExit(f"space line {number}: a log domain needs low > 0")
        domains[name] = {"low": low, "high": high, "kind": kind,
                         "limits": [reg_low, reg_high]}
    if len(domains) > MAX_PARAMS:
        raise SystemExit(f"{len(domains)} parameters: at most {MAX_PARAMS} per study")
    return domains


def trust_region(centre: float, low: float, high: float, kind: str) -> tuple[float, float]:
    """The preset value +- TRUST_FRACTION of the registered range, and for a positive
    value within a factor TRUST_FACTOR of it (a 0.1 in [0, 64] stays small); an
    integer gets at least one step either way."""
    half = TRUST_FRACTION * (high - low)
    lo, hi = centre - half, centre + half
    if centre > 0:
        lo, hi = max(lo, centre / TRUST_FACTOR), min(hi, centre * TRUST_FACTOR)
    if kind == "int":
        lo, hi = min(lo, centre - 1), max(hi, centre + 1)
    return max(low, lo), min(high, hi)


def suggest(trial: optuna.Trial, domains: dict[str, dict]) -> dict[str, float]:
    out = {}
    for name, d in domains.items():
        if d["kind"] == "int":
            out[name] = float(trial.suggest_int(name, math.ceil(d["low"]), math.floor(d["high"])))
        else:
            out[name] = trial.suggest_float(name, d["low"], d["high"], log=d["kind"] == "log")
    return out


def warm_start_point(domains: dict[str, dict], preset: dict[str, float],
                     specs: dict[str, tuple[float, float, float]]) -> dict[str, float]:
    """The preset's own values (codec defaults where it sets none)."""
    point = {}
    for name, d in domains.items():
        value = min(max(preset.get(name, specs[name][0]), d["low"]), d["high"])
        point[name] = int(round(value)) if d["kind"] == "int" else value
    return point


def sparse_moves(domains: dict[str, dict], count: int, seed: int) -> list[dict[str, float]]:
    """Random points of the trust region, each moving a random SPARSE_SHARE of the
    parameters (the rest stay at the preset).

    Moving all of them at once sums many small losses: in tp-av1-fast-v1 every
    one of 12 all-parameter random starts lost 2.5-7 % J, while single moves of
    the same size were within +-1.3 %.
    """
    rng = random.Random(seed)
    out = []
    for _ in range(count):
        point = {}
        for name in rng.sample(sorted(domains), max(1, round(len(domains) * SPARSE_SHARE))):
            d = domains[name]
            value = rng.uniform(d["low"], d["high"])
            point[name] = float(round(value)) if d["kind"] == "int" else value
        out.append(point)
    return out


def widened(domains: dict[str, dict], front: list[optuna.trial.FrozenTrial]) -> dict[str, dict]:
    """Domains with every edge the front presses on moved out by the half-width."""
    out = {}
    for name, d in domains.items():
        d = dict(d)
        width = d["high"] - d["low"]
        values = [t.params[name] for t in front if name in t.params]
        if values and width > 0:
            if min(values) <= d["low"] + EDGE_FRACTION * width:
                d["low"] = max(d["limits"][0], d["low"] - width / 2)
            if max(values) >= d["high"] - EDGE_FRACTION * width:
                d["high"] = min(d["limits"][1], d["high"] + width / 2)
            if d["kind"] == "log":
                d["low"] = max(d["low"], domains[name]["low"])
        out[name] = d
    return out


# --- clips --------------------------------------------------------------------------

def draw_sets(key: str, half: str) -> tuple[list[Clip], list[Clip]]:
    """(trial clips, re-check clips) from the train-split L1+L2 families of draw `key`."""
    paths = load_paths()
    draw = pool.draw(pool.load_pool(paths, levels.usable), key, FRAMES)
    queues: dict[str, list[Clip]] = {s: [] for s in pool.STRATA}
    for clip in draw.levels[pool.QUICK] + draw.levels[pool.ADOPT]:
        if clip.split == "train":
            queues[pool.stratum(clip)].append(clip)
    ordered: list[Clip] = []
    while any(queues.values()):
        for queue in queues.values():
            if queue:
                ordered.append(queue.pop(0))
    if half == "none":
        return ordered[:TRIAL_CLIPS], ordered[TRIAL_CLIPS:]
    mine, other = (ordered[0::2], ordered[1::2]) if half == "a" else (ordered[1::2], ordered[0::2])
    return mine[:TRIAL_CLIPS], other


def assign_rungs(clips: list[Clip], offset: int = 0) -> dict[str, int]:
    """One ladder rung per clip, cycled low to high over the set (strata interleave)."""
    return {c.name: (i + offset) % len(clip_targets(c, realuse.LADDER_KBPS))
            for i, c in enumerate(clips)}


def clip_record(clips: list[Clip]) -> list[dict]:
    return [{"clip": c.name, "start_frame": c.start_frame, "class": c.content_class}
            for c in clips]


def clips_from_record(record: list[dict]) -> list[Clip]:
    by_name = {c.name: c for c in pool.load_pool(load_paths())}
    missing = [r["clip"] for r in record if r["clip"] not in by_name]
    if missing:
        raise SystemExit(f"study clips no longer in the pool: {', '.join(missing)}")
    return [replace(by_name[r["clip"]], start_frame=r["start_frame"]) for r in record]


# --- measurement --------------------------------------------------------------------

def param_pairs(values: dict[str, float]) -> list[str]:
    return [f"{name}={value!r}" for name, value in sorted(values.items())]


def family(codec: Codec, binary: Path, values: dict[str, float], name: str) -> Family:
    return Family(name, codec, binary, realuse.param_args(param_pairs(values)),
                  own=True, cqp=False)


def settings_label(values: dict[str, float]) -> str:
    return hashlib.sha256(" ".join(param_pairs(values)).encode()).hexdigest()[:12]


def single_points(runner: realuse.Runner, anchor: Family, test: Family, clips: list[Clip],
                  rungs: dict[str, int]) -> dict[str, dict]:
    """Per clip {"class", "quality", "rung", "noncompliant"}: the test's one rung
    against the anchor's full (cached) curve."""
    curves = runner.measure(f"tune {test.name}", [anchor], clips, FRAMES, None, budgeted=False)
    jobs = runner.points([test], clips, FRAMES, None,
                         ladder=lambda c: [clip_targets(c, realuse.LADDER_KBPS)[rungs[c.name]]])
    tests = runner.curves(jobs, runner.run_jobs(jobs))
    rows = {}
    for clip in clips:
        points = tests[(test.name, clip.name)]
        if not points:
            continue
        rows[clip.name] = {"class": clip.content_class, "rung": rungs[clip.name],
                           "quality": jreal.point_quality(curves[(anchor.name, clip.name)],
                                                          points[0]),
                           "noncompliant": int(jreal.noncompliant(points[0]))}
        rows[clip.name]["quality_low"] = rows[clip.name]["quality"]  # interval's clip J
    return rows


def balanced_j(rows: dict[str, dict]) -> float | None:
    classes: dict[str, list[float]] = {}
    for row in rows.values():
        if row["quality"] is not None:
            classes.setdefault(row["class"], []).append(row["quality"])
    return sum(sum(v) / len(v) for v in classes.values()) / len(classes) if classes else None


def rung_trend(rows: dict[str, dict]) -> tuple[float, float]:
    """(J change from the lowest to the highest rung, its t-value) by least squares."""
    pairs = [(r["rung"], r["quality"]) for r in rows.values() if r["quality"] is not None]
    x = np.array([p[0] for p in pairs], float)
    y = np.array([p[1] for p in pairs], float)
    if len(pairs) < 4 or np.ptp(x) == 0:
        return 0.0, 0.0
    slope, intercept = np.polyfit(x, y, 1)
    residual = y - (slope * x + intercept)
    error = math.sqrt(residual @ residual / (len(x) - 2) / ((x - x.mean()) @ (x - x.mean())))
    return float(slope * (LADDER_RUNGS - 1)), float(slope / error) if error > 0 else math.inf


def class_constraints(rows: dict[str, dict]) -> list[float]:
    """Class guard and buffer guard (<= 0 when met)."""
    classes: dict[str, list[float]] = {}
    for row in rows.values():
        if row["quality"] is not None:
            classes.setdefault(row["class"], []).append(row["quality"])
    worst = max((sum(v) / len(v) for v in classes.values()), default=0.0)
    return [worst - jreal.CLASS_GUARD_PCT,
            float(sum(row.get("noncompliant", 0) for row in rows.values()))]


def cpu_cost(binary: Path, codec: Codec, values: dict[str, float]) -> float:
    """Millions of x86 instructions per frame (one CPU slot while callgrind runs)."""
    work_root = load_paths().work
    work_root.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="tune-cost-", dir=work_root) as work, \
            slots.cpu_slots(1):
        return instruction_cost(binary, codec, values, Path(work)).per_frame(DEFAULT_INTRA_PERIOD)


# --- the study ----------------------------------------------------------------------

class Study:
    """One study's fixed setting (its user attributes) and its objective."""

    def __init__(self, study: optuna.Study):
        attrs = study.user_attrs
        self.study = study
        self.codec = Codec(attrs["codec"])
        self.binary = Path(attrs["binary"])
        self.preset: dict[str, float] = attrs["preset_values"]
        self.domains: dict[str, dict] = attrs["domains"]
        self.clips = clips_from_record(attrs["clips"])
        self.recheck_clips = clips_from_record(attrs["recheck_clips"])
        self.rungs: dict[str, int] = attrs["rungs"]
        self.anchor_cost: float = attrs["anchor_cost"]
        self.k: float = attrs["k"]
        self.workers: int = attrs["workers"]
        self.anchor = family(self.codec, self.binary, self.preset, f"nanocodec-{self.codec.value}")
        self.lock = threading.Lock()

    def runner(self, workers: int) -> realuse.Runner:
        return realuse.Runner(load_paths(), EVALUATION_GATE, workers, over_budget=False)

    def check_binary(self) -> None:
        if file_sha256(self.binary) != self.study.user_attrs["binary_sha256"]:
            raise SystemExit(f"{self.binary} changed since the study began: start a new study")

    def front(self) -> list[optuna.trial.FrozenTrial]:
        dropped = {int(n) for n, r in self.study.user_attrs.get("rechecks", {}).items()
                   if r["dropped"]}
        return [t for t in pareto_front(self.study.get_trials(deepcopy=False))
                if t.number not in dropped]

    def dominated(self, stats: dict, cpu: float) -> bool:
        return stats["lo"] is not None and any(
            t.values[1] <= cpu and t.values[0] < stats["lo"] for t in self.front())

    def objective(self, trial: optuna.Trial) -> tuple[float, float]:
        with self.lock:
            domains = self.domains
        values = {**self.preset, **suggest(trial, domains)}
        test = family(self.codec, self.binary, values,
                      f"nanocodec-{self.codec.value}@{settings_label(values)}")
        runner = self.runner(max(1, self.workers // PARALLEL_TRIALS))
        started = time.monotonic()
        stage_1, stage_2 = self.clips[:STAGE_1_CLIPS], self.clips[STAGE_1_CLIPS:]
        with ThreadPoolExecutor(1) as background:
            cost = background.submit(cpu_cost, self.binary, self.codec, values)
            rows = single_points(runner, self.anchor, test, stage_1, self.rungs)
            cpu = cost.result() / self.anchor_cost
        stats = interval.interval(rows, None, 0.0)
        trial.set_user_attr("stage_1", {"j": stats["mean"], "lo": stats["lo"],
                                        "hi": stats["hi"], "n": stats["n"],
                                        "seconds": round(time.monotonic() - started)})
        fidelity = STOPPED if ((stats["lo"] is not None and stats["lo"] > interval.STOP_LOWER_PCT)
                               or self.dominated(stats, cpu)) else FULL
        if fidelity == FULL:
            rows |= single_points(runner, self.anchor, test, stage_2, self.rungs)
        j = balanced_j(rows)
        if j is None:
            raise ValueError("no J_real quality on any clip")
        constraint = class_constraints(rows)
        change, t_value = rung_trend(rows)
        trial.set_user_attr("rung_trend", [change, t_value])
        if fidelity == FULL and abs(change) > RESHAPE_PCT and abs(t_value) > RESHAPE_T:
            fidelity = LADDER
            j, constraint = self.ladder_j(runner, test)
        trial.set_user_attr(FIDELITY_ATTR, fidelity)
        trial.set_user_attr(CONSTRAINT_ATTR, constraint)
        trial.set_user_attr("seconds", round(time.monotonic() - started))
        refused = sorted(runner.refused.get(test.name, ()))
        if refused:
            trial.set_user_attr("refused", refused)
        print(f"trial {trial.number}: fidelity {fidelity}, J {j:+.2f}%, CPU x{cpu:.3f}, "
              f"rung trend {change:+.2f}% (t {t_value:+.1f}), "
              f"{time.monotonic() - started:.0f} s", flush=True)
        return j, cpu

    def ladder_j(self, runner: realuse.Runner, test: Family) -> tuple[float, list[float]]:
        """Full-ladder J_real and guards on the first LADDER_CLIPS trial clips."""
        clips = self.clips[:LADDER_CLIPS]
        curves = runner.measure(f"tune ladder {test.name}", [self.anchor, test], clips, FRAMES,
                                None, budgeted=False)
        summary = jreal.summarise(realuse.compare(curves, self.anchor.name, test.name, clips,
                                                  paired=True))
        full, low = summary["quality"]["balanced"], summary["quality_low"]["balanced"]
        if full is None or low is None:
            raise ValueError("no full-ladder J_real quality")
        worst = max([v for term in ("quality", "quality_low")
                     for v in summary[term]["classes"].values()], default=0.0)
        buffer = summary["compliance"]
        excess = float(buffer["test_noncompliant"] - buffer["anchor_noncompliant"])
        return (full + low) / 2, [worst - jreal.CLASS_GUARD_PCT, excess]

    def recheck(self, checkpoint: int) -> None:
        """Re-measure unchecked front points on fresh clips; drop shrunk gains; widen
        domains the front presses on."""
        attrs = dict(self.study.user_attrs.get("rechecks", {}))
        front = self.front()
        rng = random.Random(checkpoint)
        fresh = rng.sample(self.recheck_clips, min(RECHECK_CLIPS, len(self.recheck_clips)))
        rungs = assign_rungs(fresh, checkpoint)
        runner = self.runner(self.workers)
        for trial in front:
            if str(trial.number) in attrs or trial.values[0] >= 0:
                continue
            values = {**self.preset, **trial.params}
            test = family(self.codec, self.binary, values,
                          f"nanocodec-{self.codec.value}@{settings_label(values)}")
            j = balanced_j(single_points(runner, self.anchor, test, fresh, rungs))
            dropped = j is None or j > trial.values[0] * (1 - RECHECK_SHRINK)
            attrs[str(trial.number)] = {"j_trial": trial.values[0], "j_fresh": j,
                                        "clips": len(fresh), "dropped": dropped}
            print(f"re-check #{trial.number}: J {trial.values[0]:+.2f}% -> fresh "
                  f"{'n/a' if j is None else f'{j:+.2f}%'}"
                  + (" DROPPED" if dropped else ""), flush=True)
        self.study.set_user_attr("rechecks", attrs)
        with self.lock:
            self.domains = widened(self.domains, self.front())
            self.study.set_user_attr("domains", self.domains)

    def after_trial(self, study: optuna.Study, trial: optuna.trial.FrozenTrial) -> None:
        done = sum(t.state == optuna.trial.TrialState.COMPLETE for t in study.trials)
        if done and done % RECHECK_EVERY == 0 and \
                study.user_attrs.get("last_recheck", 0) < done:
            study.set_user_attr("last_recheck", done)
            self.recheck(done)


def pareto_front(trials: list[optuna.trial.FrozenTrial]) -> list[optuna.trial.FrozenTrial]:
    """Nondominated full-fidelity trials that meet the constraints."""
    done = [t for t in trials if t.state == optuna.trial.TrialState.COMPLETE
            and t.user_attrs.get(FIDELITY_ATTR) in (FULL, LADDER)
            and max(t.user_attrs.get(CONSTRAINT_ATTR, [0.0])) <= 0]
    return [t for t in done if not any(
        all(a <= b for a, b in zip(o.values, t.values)) and o.values != t.values
        for o in done)]


def score(values: list[float], k: float) -> float:
    """J + k * dCPU (percent): the order finalists are taken in."""
    return values[0] + k * 100 * (values[1] - 1)


def constraints_of(trial: optuna.trial.FrozenTrial) -> list[float]:
    return trial.user_attrs.get(CONSTRAINT_ATTR, [0.0, 0.0])


def load(name: str) -> optuna.Study:
    study = optuna.load_study(study_name=name, storage=study_storage(name))
    if study.user_attrs.get("protocol") != PROTOCOL:
        raise SystemExit(f"{name} is not a {PROTOCOL} study (legacy studies: `tune "
                         "front-legacy`)")
    return study


def sampler(seed: int) -> optuna.samplers.TPESampler:
    return optuna.samplers.TPESampler(multivariate=True, constant_liar=True, seed=seed,
                                      n_startup_trials=TPE_STARTUP_TRIALS,
                                      constraints_func=constraints_of)


def create(args: argparse.Namespace) -> optuna.Study:
    """A new study: clips, rungs, domains and preset recorded, the anchor measured once."""
    if not (args.codec and args.binary and (args.space or args.params)):
        raise SystemExit("a new study needs --codec, --binary and --space or --params")
    codec = Codec(args.codec)
    binary, commit = levels.build(args.binary, load_paths(), "tune")
    specs = specs_of(binary, codec)
    presets = binary.parent / "presets"
    presets = presets if presets.is_dir() else REPO_ROOT / "presets"
    preset = read_preset(presets / f"{args.preset}.toml") if args.preset != "default" else {}
    space = Path(args.space).read_text() if args.space else "\n".join(args.params.split(","))
    domains = read_space(space, specs, preset)
    key = pool.rotation_key(args.rotation)
    clips, recheck = draw_sets(key, args.half)
    workers = min(args.workers, MAX_WORKERS)
    print(f"study {args.study}: {codec.value} {args.preset}, {len(domains)} parameters, "
          f"rotation {key}, {len(clips)} trial clips, {len(recheck)} re-check clips",
          flush=True)
    anchor = family(codec, binary, preset, f"nanocodec-{codec.value}")
    runner = realuse.Runner(load_paths(), EVALUATION_GATE, workers, over_budget=False)
    # The re-check clips' anchor curves are measured at the first re-check.
    runner.measure("tune anchor curves", [anchor], clips, FRAMES, None, budgeted=False)
    anchor_cost = cpu_cost(binary, codec, preset)
    study = optuna.create_study(study_name=args.study, storage=study_storage(args.study),
                                directions=["minimize", "minimize"], sampler=sampler(args.seed))
    attrs = {"protocol": PROTOCOL, "codec": codec.value, "preset": args.preset,
             "preset_values": preset, "binary": str(binary),
             "binary_sha256": file_sha256(binary), "commit": commit or args.commit or "",
             "domains": domains, "rotation": key, "half": args.half,
             "clips": clip_record(clips), "recheck_clips": clip_record(recheck),
             "rungs": assign_rungs(clips), "frames": FRAMES, "k": args.k,
             "workers": workers, "measurement": measurement_fingerprint(),
             "anchor_cost": anchor_cost}
    for name, value in attrs.items():
        study.set_user_attr(name, value)
    start = warm_start_point(domains, preset, specs)
    study.enqueue_trial(start, user_attrs={"warm_start": "preset"})
    for moves in sparse_moves(domains, TPE_STARTUP_TRIALS - 1, args.seed):
        study.enqueue_trial({**start, **moves}, user_attrs={"warm_start": "sparse"})
    return study


def search(args: argparse.Namespace) -> None:
    if args.study in optuna.study.get_all_study_names(study_storage(args.study)):
        study = load(args.study)
        study.sampler = sampler(args.seed)
    else:
        study = create(args)
    setting = Study(serialize_trial_acquisition(study))
    setting.check_binary()
    done = sum(t.state == optuna.trial.TrialState.COMPLETE for t in study.trials)
    remaining = max(0, args.trials - done)
    print(f"{done} trials done, {remaining} to go ({PARALLEL_TRIALS} at a time)", flush=True)
    if remaining:
        study.optimize(setting.objective, n_trials=remaining, n_jobs=PARALLEL_TRIALS,
                       timeout=args.timeout * 60 if args.timeout else None,
                       catch=(ValueError, RuntimeError), callbacks=[setting.after_trial])
    print_front(study)
    done = sum(t.state == optuna.trial.TrialState.COMPLETE for t in study.trials)
    if args.finalists and done >= args.trials:
        run_finalists(study, args.finalists, args.workers)


# --- finalists, L3 and agreement ----------------------------------------------------

def jetson_ratios(commit: str, codec: Codec, preset: dict[str, float],
                  candidates: dict[str, dict[str, float]]) -> dict[str, float]:
    """Jetson cycles ratio to the preset per candidate ({} when it cannot be measured)."""
    if not commit:
        print("no commit recorded (bare --binary): x86 CPU only", flush=True)
        return {}
    try:
        measured = jetson.cost(commit, codec, QUANTIZERS[codec][2],
                               {"preset": preset, **{f"c{n}": v for n, v in candidates.items()}})
    except (RuntimeError, OSError, SystemExit) as error:
        print(f"Jetson cost failed ({error}): x86 CPU only", flush=True)
        return {}
    return {name.removeprefix("c"): r["cycles"] for name, r in measured.items()
            if name != "preset"}


def l3_check(setting: Study, values: dict[str, float], label: str, x86_ratio: float,
             jetson_ratio: float | None, workers: int) -> dict:
    """L3 of the study's draw for one candidate (full ladder, J with the combined dCPU)."""
    x86 = 100 * (x86_ratio - 1)
    jet = None if jetson_ratio is None else 100 * (jetson_ratio - 1)
    dcpu = x86 if jet is None else (JETSON_WEIGHT * jet + x86) / (JETSON_WEIGHT + 1)
    test = family(setting.codec, setting.binary, values, f"nanocodec-{setting.codec.value}@{label}")
    check_args = argparse.Namespace(frames=FRAMES, rotation=setting.study.user_attrs["rotation"],
                                    max_level=len(pool.LEVELS), dcpu=dcpu, k=setting.k,
                                    all_stages=False)
    print(f"== {label}: dCPU x86 {x86:+.1f}%" + (f", Jetson {jet:+.1f}%" if jet is not None
                                                  else "") + "; L3", flush=True)
    level = levels.run(setting.runner(workers), (setting.anchor, test), load_paths(),
                       check_args, (pool.FINAL,))["levels"].get(pool.FINAL)
    return {"dcpu_x86": x86, "dcpu_jetson": jet, "dcpu": dcpu, "l3": level,
            "passed": bool(level) and level["decision"] == interval.BETTER}


def run_finalists(study: optuna.Study, count: int, workers: int) -> dict:
    """Jetson cost, then L3, for the best `count` front points (resumable)."""
    setting = Study(study)
    setting.check_binary()
    # Only points that beat the preset on J + k dCPU are worth an L3.
    better = [t for t in setting.front() if score(t.values, setting.k) < 0]
    picks = sorted(better, key=lambda t: score(t.values, setting.k))[:count]
    if not picks:
        print(f"no front point beats the preset at k {setting.k:g}: no finalists", flush=True)
    results: dict = dict(study.user_attrs.get("finalists", {}))
    todo = {str(t.number): t for t in picks if str(t.number) not in results}
    values = {n: {**setting.preset, **t.params} for n, t in todo.items()}
    jetson_cpu = jetson_ratios(study.user_attrs["commit"], setting.codec, setting.preset,
                               values) if todo else {}
    for number, trial in todo.items():
        result = l3_check(setting, values[number], f"t{number}", trial.values[1],
                          jetson_cpu.get(number), workers)
        results[number] = {"j": trial.values[0], **result}
        study.set_user_attr("finalists", results)
    print_finalists(results)
    return results


def finalists(args: argparse.Namespace) -> None:
    run_finalists(load(args.study), args.count, args.workers)


def best_point(study: optuna.Study) -> optuna.trial.FrozenTrial:
    """A study's best passed finalist, else its best front point by score."""
    setting = Study(study)
    passed = [int(n) for n, r in study.user_attrs.get("finalists", {}).items() if r["passed"]]
    candidates = [t for t in setting.front() if t.number in passed] or setting.front()
    if not candidates:
        raise SystemExit(f"{study.study_name} has no front yet")
    return min(candidates, key=lambda t: score(t.values, setting.k))


def agreed_moves(preset: dict[str, float], domains: dict[str, dict],
                 points: list[dict[str, float]]) -> dict[str, float]:
    """The moves every point makes in the same direction, each by the smallest step."""
    agreed = {}
    for name, d in domains.items():
        base = preset.get(name)
        if base is None:
            continue
        moves = [p[name] - base for p in points]
        floor = AGREE_MIN_MOVE * (d["high"] - d["low"])
        if all(m > floor for m in moves) or all(m < -floor for m in moves):
            step = min(moves, key=abs)
            agreed[name] = round(base + step) if d["kind"] == "int" else base + step
    return agreed


def agree(args: argparse.Namespace) -> None:
    """Moves two (or more) studies of one preset agree on, checked on L3."""
    studies = [load(name) for name in args.studies.split(",")]
    first = Study(studies[0])
    if len({(s.user_attrs["preset"], s.user_attrs["binary_sha256"]) for s in studies}) > 1:
        raise SystemExit("agreement needs studies of one preset and one binary")
    points = [best_point(s).params for s in studies]
    moves = agreed_moves(first.preset, first.domains, points)
    print(f"agreed moves: {moves or 'none'}", flush=True)
    report = {"studies": args.studies, "points": points, "moves": moves}
    if moves:
        values = {**first.preset, **moves}
        x86 = cpu_cost(first.binary, first.codec, values) / first.anchor_cost
        jet = jetson_ratios(studies[0].user_attrs["commit"], first.codec, first.preset,
                            {"agreed": values}).get("agreed")
        report |= {"values": values, "x86_ratio": x86,
                   **l3_check(first, values, "agreed", x86, jet, args.workers)}
    path = TUNING_DIR / f"agree-{'-'.join(s.study_name for s in studies)}.json"
    path.write_text(json.dumps(report, indent=1, default=str) + "\n")
    print(f"wrote {path}" + (f"; L3 {report['l3'] and report['l3']['decision']}"
                             if moves else ""))


# --- reports ------------------------------------------------------------------------

def overfit(results: dict) -> dict | None:
    """Trial-set J vs L3 J over the finalists: the study's overfit gap."""
    pairs = [(r["j"], r["l3"]["mean"]) for r in results.values()
             if r.get("l3") and r["l3"].get("mean") is not None]
    if not pairs:
        return None
    trial = float(np.median([p[0] for p in pairs]))
    final = float(np.median([p[1] for p in pairs]))
    return {"trial_j": trial, "l3_j": final, "gap": final - trial,
            "distrusted": trial < 0 and final > trial * TRUST_GAIN_SHARE}


def print_front(study: optuna.Study) -> None:
    trials = study.trials
    complete = [t for t in trials if t.state == optuna.trial.TrialState.COMPLETE]
    count = lambda f: sum(t.user_attrs.get(FIDELITY_ATTR) == f for t in complete)
    seconds = [t.user_attrs["seconds"] for t in complete if "seconds" in t.user_attrs]
    k = study.user_attrs["k"]
    print(f"study {study.study_name} ({study.user_attrs['codec']} {study.user_attrs['preset']}): "
          f"{len(complete)} trials ({count(STOPPED)} stopped at stage 1, {count(LADDER)} "
          f"escalated to the full ladder), median {np.median(seconds) if seconds else 0:.0f} s; "
          f"front (J vs preset, x86 CPU ratio, score J + {k:g} dCPU):")
    for t in sorted(Study(study).front(), key=lambda t: t.values[1]):
        print(f"  #{t.number:3d}  J {t.values[0]:+6.2f}%  CPU x{t.values[1]:.3f}  "
              f"score {score(t.values, k):+6.2f}  "
              + ", ".join(f"{n}={v:.4g}" for n, v in sorted(t.params.items())))


def front(args: argparse.Namespace) -> None:
    print_front(load(args.study))


def print_finalists(results: dict) -> None:
    for line in finalist_table(results):
        print(line)


def finalist_table(results: dict) -> list[str]:
    pct = lambda v: "n/a" if v is None else f"{v:+.2f}%"
    lines = ["| trial | J (trial clips) | L3 J (90% interval, n) | overfit gap | dCPU x86 | "
             "dCPU Jetson | L3 | passed |", "|---|---|---|---|---|---|---|---|"]
    for number, r in sorted(results.items(), key=lambda kv: kv[0]):
        l3 = r["l3"] or {}
        stats = (f"{pct(l3.get('mean'))} [{pct(l3.get('lo'))}, {pct(l3.get('hi'))}], "
                 f"n {l3.get('n')}") if l3 else "n/a"
        gap = l3["mean"] - r["j"] if l3.get("mean") is not None else None
        lines.append(f"| #{number} | {pct(r['j'])} | {stats} | {pct(gap)} | "
                     f"{pct(r['dcpu_x86'])} | {pct(r['dcpu_jetson'])} | "
                     f"{l3.get('decision', 'n/a')} | {'yes' if r['passed'] else 'no'} |")
    gap = overfit(results)
    if gap:
        lines.append("")
        lines.append(f"Overfit: median trial J {gap['trial_j']:+.2f}% vs L3 {gap['l3_j']:+.2f}% "
                     f"(gap {gap['gap']:+.2f}%)"
                     + (": DISTRUSTED (L3 keeps under half the trial gain)"
                        if gap["distrusted"] else ""))
    return lines


def write_presets(args: argparse.Namespace) -> None:
    """Candidate preset files (passed finalists, or --trials) and the study report."""
    study = load(args.study)
    attrs = study.user_attrs
    results = attrs.get("finalists", {})
    numbers = ([int(n) for n in args.trials.split(",")] if args.trials
               else sorted(int(n) for n, r in results.items() if r["passed"]))
    out = Path(args.out) if args.out else REPO_ROOT / "presets" / "candidates"
    out.mkdir(parents=True, exist_ok=True)
    report_dir = TUNING_DIR / study.study_name
    report_dir.mkdir(parents=True, exist_ok=True)
    for number in numbers:
        trial = study.trials[number]
        values = {**attrs["preset_values"], **trial.params}
        result = results.get(str(number))
        path = out / f"{attrs['preset']}-{study.study_name}-t{number}.toml"
        header = [f"# Candidate for {attrs['preset']} from tuning study {study.study_name}, "
                  f"trial {number} ({PROTOCOL}, rotation {attrs['rotation']}).",
                  f"# Trial clips vs {attrs['preset']}: J {trial.values[0]:+.2f}%, "
                  f"x86 CPU x{trial.values[1]:.3f}."]
        if result and result["l3"]:
            l3 = result["l3"]
            header.append(f"# L3: {l3['decision']}, J {l3['mean']:+.2f}% "
                          f"[{l3['lo']:+.2f}, {l3['hi']:+.2f}], n {l3['n']}; dCPU "
                          f"{result['dcpu']:+.2f}% (x86 {result['dcpu_x86']:+.2f}%).")
        header.append("# Review before landing: nothing here is adopted automatically.")
        path.write_text("\n".join(header + [f"{k} = {v!r}" for k, v in sorted(values.items())])
                        + "\n")
        print(f"wrote {path}")
    plot = plot_front(study, report_dir / "front.png", numbers)
    report = report_dir / "report.md"
    report.write_text("\n".join(
        [f"# Study {study.study_name}", "",
         f"{attrs['codec']} {attrs['preset']}, {len(attrs['domains'])} parameters, rotation "
         f"{attrs['rotation']}, {len(attrs['clips'])} trial clips (one rung each), "
         f"{len(attrs['recheck_clips'])} re-check clips.", "",
         f"![front]({plot.name})", "", "## Finalists (L3 of the study's draw)", "",
         *finalist_table(results), "", "## Re-checks on fresh clips", "",
         *[f"- #{n}: {r['j_trial']:+.2f}% -> {r['j_fresh']}"
           + (" (dropped)" if r["dropped"] else "")
           for n, r in sorted(attrs.get("rechecks", {}).items())], "",
         "## Written candidates", "", *[f"- trial {n}" for n in numbers]]) + "\n")
    print(f"wrote {report}")


def plot_front(study: optuna.Study, path: Path, chosen: list[int]) -> Path:
    import matplotlib
    matplotlib.use("Agg")
    import matplotlib.pyplot as plt
    trials = [t for t in study.trials if t.state == optuna.trial.TrialState.COMPLETE]
    fig, ax = plt.subplots(figsize=(7, 4.5), dpi=120)
    for fidelity, colour, label in ((STOPPED, "#c8c8c8", "stopped at stage 1"),
                                    (FULL, "#8fa3b8", "all trial clips"),
                                    (LADDER, "#c98f5a", "escalated to the full ladder")):
        points = [t for t in trials if t.user_attrs.get(FIDELITY_ATTR) == fidelity]
        if points:
            ax.scatter([t.values[1] for t in points], [t.values[0] for t in points], s=14,
                       color=colour, label=label)
    front_points = sorted(Study(study).front(), key=lambda t: t.values[1])
    ax.plot([t.values[1] for t in front_points], [t.values[0] for t in front_points],
            "-o", color="#1f5fa8", markersize=5, label="front")
    for t in front_points:
        if t.number in chosen:
            ax.annotate(f"#{t.number}", (t.values[1], t.values[0]), textcoords="offset points",
                        xytext=(4, 4), fontsize=8)
    ax.axhline(0, color="#888", linewidth=0.6)
    ax.axvline(1, color="#888", linewidth=0.6)
    ax.set_xlabel("x86 instructions per frame (ratio to preset)")
    ax.set_ylabel("J_real quality vs preset (%, lower is better)")
    ax.set_title(f"{study.study_name}: {study.user_attrs['preset']}")
    ax.legend(frameon=False, fontsize=8)
    fig.tight_layout()
    fig.savefig(path)
    plt.close(fig)
    return path


def add_commands(sub) -> None:
    """The protocol's subcommands on nceval.tune's parser."""
    s = sub.add_parser("search", help="run or resume a study (J_real vs CPU, pool clips)")
    s.add_argument("--study", required=True)
    s.add_argument("--codec", choices=[c.value for c in Codec])
    s.add_argument("--preset", default="default", help="the preset tuned and measured against")
    s.add_argument("--binary", help="nanocodec binary, or a commit (built and cached)")
    s.add_argument("--commit", help="the binary's commit, for the Jetson build")
    space = s.add_mutually_exclusive_group()
    space.add_argument("--space", help="search-space file (`name [low high] [int|log]` lines)")
    space.add_argument("--params", help="comma-separated parameter names (trust region)")
    s.add_argument("--half", choices=("none", "a", "b"), default="none",
                   help="a/b: disjoint clip halves for two agreeing studies")
    s.add_argument("--trials", type=int, default=100)
    s.add_argument("--workers", type=int, default=MAX_WORKERS)
    s.add_argument("--rotation", help="pool rotation key (default: today, UTC)")
    s.add_argument("--k", type=float, default=jreal.K_CPU,
                   help="CPU weight for finalist order and L3's J (0.1: Default quality arms)")
    s.add_argument("--seed", type=int, default=1)
    s.add_argument("--timeout", type=float, help="stop starting trials after N minutes")
    s.add_argument("--finalists", type=int, default=FINALISTS,
                   help="front points checked on Jetson and L3 once the trials are done")
    s.set_defaults(func=search)
    f = sub.add_parser("front", help="a study's Pareto front")
    f.add_argument("--study", required=True)
    f.set_defaults(func=front)
    n = sub.add_parser("finalists", help="Jetson cost and L3 for the front's best points")
    n.add_argument("--study", required=True)
    n.add_argument("--count", type=int, default=FINALISTS)
    n.add_argument("--workers", type=int, default=MAX_WORKERS)
    n.set_defaults(func=finalists)
    w = sub.add_parser("write-presets", help="candidate preset files and the study report")
    w.add_argument("--study", required=True)
    w.add_argument("--trials", help="comma-separated trial numbers (default: passed finalists)")
    w.add_argument("--out", help="directory (default: presets/candidates)")
    w.set_defaults(func=write_presets)
    a = sub.add_parser("agree", help="L3-check the moves two studies agree on")
    a.add_argument("--studies", required=True, help="comma-separated, e.g. X-a,X-b")
    a.add_argument("--workers", type=int, default=MAX_WORKERS)
    a.set_defaults(func=agree)
