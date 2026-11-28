#!/usr/bin/env python3
"""The dev screen: one change against its base, measured as a benchmark run on both chips.

    python3 tools/bench/devscreen.py screen --codec av1 --preset faster --param a.b=1 \\
        [--base-param c.d=2 ...] [--commit HEAD] [--k K] [--json OUT]
    python3 tools/bench/devscreen.py select        # (re)write the DEV clip set, DEV_SET
    python3 tools/bench/devscreen.py clips         # its raw clips, DEV_CLIPS (once)

`nceval.quick` runs `screen`; it is the one acceptance path (owner, 2026-11-28: a dev screen
IS a benchmark run). Nothing here times, decodes or scores on its own: it is the benchmark's
tools in a small configuration.

  - **Plan** (`tools/bench/plan.py`): the rung's benchmark family on the DEV clip set, the full
    CBR ladder (`nceval.rate_ladder`) under the benchmark's conditions (`nceval.fairness`), the
    150-frame window on every clip and the 600-frame window with a key every 150 where the set
    gives one (D7/D8). Two families: the base (the commit at the preset, plus `--base-param`)
    and the candidate (the same binary, plus `--param`, family `<base>~cand`).
  - **Timing** (`fleet.py run`, `box.py`): one c8i.2xlarge and one c8g.2xlarge spot box, one
    timed encode at a time on the timing CPU, V2/V4/V5/V7/V8/V9 checked, references and canaries
    as the benchmark has them. Each queue unit is one clip with both families' jobs, ordered
    base, candidate on its first rung, then candidate, base on the next (A B, B A, ...), so
    each pair runs on the same box and core, back to back (`fleet.WorkQueue`, `unit`).
  - **Quality** (`fleet.py score`, `score.py`): the stored streams, decoded by our own decoder
    (NC_SCORE_OURS_DECODER, the commit's x86 build) and scored on this PC's GPU. Our streams are
    bit-exact across the chips, so the c8g series copies the c8i scores by stream SHA-256.
  - **Verdict** (`verdict`): per chip, dJ + k dCPU, with dJ the BD-J of the candidate against
    the base (per clip, the mean of its windows' BD-J; the set mean of the per-clip log ratios)
    and dCPU the set mean of the per-clip log ratios of CPU-seconds (user + system) over the
    clip's ladder, both from the same timed encodes; k is the rung's front slope
    (`nceval.front_k`). IMPROVES when the score is below 0 on both chips, DOES NOT IMPROVE
    otherwise, NO VERDICT when any clip lacks its quality or its CPU on either chip.
"""

from __future__ import annotations

import argparse
import datetime
import hashlib
import json
import math
import os
import subprocess
import sys
import threading
import time
from pathlib import Path

import numpy as np

HERE = Path(__file__).resolve().parent
REPO = HERE.parents[1]
sys.path.insert(0, str(HERE))
sys.path.insert(0, str(REPO / "eval"))
sys.path.insert(0, str(REPO / "tools" / "dev"))
import aws_cpu_ab  # noqa: E402
import build_cache  # noqa: E402
import fleet  # noqa: E402  (beside this file)
import plan  # noqa: E402
import report  # noqa: E402
from nceval import bdj, checkrun, front_k, heartbeat, launch, levers, rate_ladder  # noqa: E402

DATA = Path(os.environ.get("NC_DATA_ROOT", Path.home() / "nanocodec-data"))
#: The DEV clip set (checked in): fixed, from the dev pool (nceval.pool), never a sealed or
#: held-out clip (owner, 2026-11-28).
DEV_SET = REPO / "eval" / "clipset" / "dev-screen.json"
#: The screens' durable home: the DEV set's raw clips, the runs, the score index.
HOME = DATA / "bench" / "devscreen"
DEV_CLIPS = HOME / "clips"
RUNS = HOME / "runs"
SCORE_INDEX = HOME / "score-index"
CLIP_CACHE = HOME / "clipcache"
#: The set's class mix: the benchmark's fast subset's (bodycam 5, static 5, videocall 5,
#: drone 4, crowd 4, texture 4, lowlight 3 of 30) scaled to 12 clips.
CLASS_COUNTS = {"bodycam": 2, "static": 2, "videocall": 2, "drone": 2, "crowd": 2,
                "texture": 1, "lowlight": 1}
#: The classes whose first clip is coded at the long window (the history codes 12 of its 30
#: clips at 600 frames; VC-1K and texture sources are shorter than 600 frames).
LONG_CLASSES = ("bodycam", "static", "crowd", "drone", "lowlight")
SHORT, LONG, KEYINT = plan.SHORT_FRAMES, plan.LONG_FRAMES, plan.KEY_INTERVAL
#: The chips (the benchmark's two timing series), each with its build and box.
SERIES = {"c8i": ("x86_64", "c8i.2xlarge"), "c8g": ("aarch64", "c8g.2xlarge")}
#: The timing references' other encoder (fleet.REFERENCE_FAMILIES): the benchmark's x264.
X264 = {"x86_64": DATA / "anchors" / "x86_64-opt-bp4" / "bin" / "x264",
        "aarch64": DATA / "anchors" / "aarch64-graviton-opt-bp4" / "bin" / "x264"}
CAND_SUFFIX = "~cand"
#: Per box (2026-11-28 spot: c8i.2xlarge ~$0.06/h, c8g.2xlarge ~$0.05/h): a budget cap and a
#: lifetime well over a screen's expected box time.
BOX_BUDGET_USD = 0.3
BOX_LIFETIME_MIN = 45
#: The expected wall of a screen (launch and setup ~4 min, encodes ~2-6 min, scoring ~2 min);
#: the launch gate's figure (nceval.launch).
EXPECTED_MINUTES = 12.0
EXPECTED_USD = 0.05
#: The fleet drivers' memory cap (fleet.require_capped_scope).
DRIVER_MEMORY = "2G"
IMPROVES, DOES_NOT, NO_VERDICT = "IMPROVES THE FRONT", "DOES NOT IMPROVE", "NO VERDICT"
#: The verdict's statistics: the benchmark report's bootstrap (shown, not decisive).
BOOTSTRAP_RESAMPLES, INTERVAL, BOOTSTRAP_SEED = (report.BOOTSTRAP_RESAMPLES, report.INTERVAL,
                                                 report.BOOTSTRAP_SEED)


# --- the DEV clip set ---------------------------------------------------------------------

def select_set(pool_clips: list) -> list[dict]:
    """The DEV set from the dev pool: per class (CLASS_COUNTS) grade A first, then the most
    frames, then the name, one clip per source family and never a family another class took,
among the clips the whole ladder fits (`whole_ladder`).
    A LONG_CLASSES class's first clip is the best one with the long window's frames, coded at
    that window."""
    chosen, families = [], set()
    for content_class, count in CLASS_COUNTS.items():
        members = sorted((c for c in pool_clips if c.content_class == content_class
                          and whole_ladder(c)),
                         key=lambda c: (c.grade != "A", -c.frames, c.name))
        long_clip = next((c for c in members if c.frames >= LONG), None)
        if content_class in LONG_CLASSES and long_clip is not None:  # the long clip first
            members = [long_clip, *(c for c in members if c is not long_clip)]
        taken = 0
        for clip in members:
            if taken == count or clip.family in families:
                continue
            long_window = taken == 0 and content_class in LONG_CLASSES and clip.frames >= LONG
            chosen.append({"name": clip.name, "width": clip.width, "height": clip.height,
                           "fps": clip.fps, "source_kbps": round(clip.source_kbps, 1),
                           "content_class": content_class,
                           "frames_available": LONG if long_window else SHORT,
                           "family": clip.family, "grade": clip.grade})
            families.add(clip.family)
            taken += 1
        if taken < count:
            raise SystemExit(f"the dev pool has {taken} usable {content_class} clips, not {count}")
    return chosen


def whole_ladder(clip) -> bool:
    """Whether every rung of the ladder is within the clip's 50 % source cap (a clip with
    fewer rungs gives a short curve, and its BD-J a thin overlap)."""
    return all(rate_ladder.allowed(plan.scaled_kbps(rung, {"width": clip.width,
                                                           "height": clip.height,
                                                           "fps": clip.fps}),
                                   clip.source_kbps) for rung in plan.LADDER_720P30)


def check_unsealed(clips: list[dict]) -> None:
    """Refuse a DEV clip that is, or shares a source with, a sealed or held-out clip."""
    sealed: set[str] = set()
    for path in [REPO / "eval" / "clipset" / "fast-subset.json",
                 REPO / "eval" / "clipset" / "history-set.json",
                 *(REPO / "eval" / "clipset").glob("heldout*.json")]:
        sealed |= strings(json.loads(path.read_text()))
    bad = [c["name"] for c in clips if c["name"] in sealed or c["family"] in sealed]
    if bad:
        raise SystemExit(f"refused: DEV clips that are sealed or held out: {bad}")


def strings(value) -> set[str]:
    if isinstance(value, str):
        return {value}
    if isinstance(value, dict):
        return set().union(*map(strings, value.values())) if value else set()
    if isinstance(value, list):
        return set().union(*map(strings, value)) if value else set()
    return set()


def pool_clips() -> list:
    from nceval import pool
    from nceval.config import load_paths
    return pool.load_pool(load_paths())


def write_set() -> None:
    clips = select_set(pool_clips())
    check_unsealed(clips)
    DEV_SET.write_text(json.dumps({
        "name": "dev-screen",
        "_comment": "The dev screens' fixed clip set (tools/bench/devscreen.py select): from "
                    "the dev pool, the fast subset's class mix, never a sealed or held-out clip.",
        "clips": clips}, indent=1) + "\n")
    print(f"{len(clips)} clips -> {DEV_SET}")


def dev_clips() -> list[dict]:
    return json.loads(DEV_SET.read_text())["clips"]


def make_clips() -> None:
    """Each DEV clip's coded frames as raw I420, zstd-compressed, from the pool's own decode
    (nceval.clipframes, the pinned ffmpeg); kept (retention: devscreen)."""
    from nceval.clipframes import decoder_environment, frames_command
    pooled = {c.name: c for c in pool_clips()}
    DEV_CLIPS.mkdir(parents=True, exist_ok=True)
    for entry in dev_clips():
        target = DEV_CLIPS / f"{entry['name']}.yuv.zst"
        if target.exists():
            continue
        frames = entry["frames_available"]
        partial = target.with_suffix(".zst.part")
        decode = subprocess.Popen(frames_command(pooled[entry["name"]], frames),
                                  stdout=subprocess.PIPE, env=decoder_environment())
        subprocess.run(["zstd", "-q", "-f", "-o", str(partial)], stdin=decode.stdout, check=True)
        if decode.wait() != 0:
            partial.unlink()
            raise SystemExit(f"{entry['name']}: the decode failed")
        expected = entry["width"] * entry["height"] * 3 // 2 * frames
        size = int(subprocess.run(f"zstd -dc {partial} | wc -c", shell=True, check=True,
                                  capture_output=True, text=True).stdout)
        if size != expected:
            partial.unlink()
            raise SystemExit(f"{entry['name']}: {size} bytes decoded, {expected} expected")
        partial.rename(target)
        print(f"{target.name}: {frames} frames", flush=True)


# --- the plan ------------------------------------------------------------------------------

def with_params(argv: list[str], params: list[str]) -> list[str]:
    return [*argv, *(a for p in params for a in ("--param", p))]


def screen_jobs(codec: str, preset: str, params: list[str], base_params: list[str],
                clips: list[dict]) -> list[dict]:
    """The base family's benchmark jobs and the candidate's twins, one unit per clip, in
    interleaved order (A B on the clip's first rung, B A on the next, ...)."""
    base_family = f"nanocodec-{codec}@{preset}"
    base_jobs = plan.plan(clips, [base_family], "cbr", list(plan.LADDER_720P30), SHORT, KEYINT,
                          long_frames=LONG)
    if not base_jobs:
        raise SystemExit(f"{base_family}: the benchmark record plans no CBR job")
    jobs, rung_of_clip = [], {}
    for base in base_jobs:
        index = rung_of_clip.get(base["input"], 0)
        rung_of_clip[base["input"]] = index + 1
        base = {**base, "argv": with_params(base["argv"], base_params), "unit": base["input"]}
        cand = {**base, "family": base_family + CAND_SUFFIX,
                "id": base["id"].replace(base_family, base_family + CAND_SUFFIX, 1),
                "argv": with_params(base["argv"], params)}
        first, second = (base, cand) if index % 2 == 0 else (cand, base)
        jobs += [{**first, "unit_order": 2 * index}, {**second, "unit_order": 2 * index + 1}]
    return jobs


def run_name(codec: str, preset: str, params: list[str], base_params: list[str],
             commit: str) -> str:
    digest = hashlib.sha256(json.dumps([commit, params, base_params]).encode()).hexdigest()[:8]
    stamp = datetime.datetime.now(datetime.timezone.utc).strftime("%Y%m%d-%H%M%S")
    return f"{stamp}-{codec}-{preset}-{digest}"


def binaries(commit: str) -> dict[str, Path]:
    """{machine: the commit's release build} (tools/dev/aws_cpu_ab.release_build: the landed
    cache, else built on the build box; never a local compile)."""
    machines = sorted({machine for machine, _ in SERIES.values()})
    with_threads: dict[str, Path] = {}

    def build(machine: str) -> None:
        with_threads[machine] = aws_cpu_ab.release_build(commit, machine)
    threads = [threading.Thread(target=build, args=(m,)) for m in machines]
    for t in threads:
        t.start()
    for t in threads:
        t.join()
    missing = [m for m in machines if m not in with_threads]
    if missing:
        raise SystemExit(f"no release build of {commit[:12]} for {missing}")
    return with_threads


def stage_series(name: str, series: str, jobs_path: Path, binary: Path) -> Path:
    """One chip's run, staged by fleet.stage: its build as `nanocodec`, the reference x264."""
    machine, _ = SERIES[series]
    run = RUNS / f"{name}-{series}"
    bins = RUNS / f"{name}-{series}.bin"
    cfg = RUNS / f"{name}.cfg"
    bins.mkdir(parents=True, exist_ok=True)
    cfg.mkdir(parents=True, exist_ok=True)
    for source, target in ((binary, "nanocodec"), (X264[machine], "x264")):
        link = bins / target
        if not link.exists():
            link.symlink_to(source.resolve())
    fleet.stage(run, jobs_path, bins, cfg, DEV_CLIPS)
    return run


# --- the stages ----------------------------------------------------------------------------

def fleet_command(step: str, run: Path, series: str) -> list[str]:
    command = ["systemd-run", "--user", "--scope", "--quiet", "-p", f"MemoryMax={DRIVER_MEMORY}",
               sys.executable, str(HERE / "fleet.py"), step, str(run), "--series", series]
    if step == "run":
        command += ["--type", SERIES[series][1], "--boxes", "1", "--budget", str(BOX_BUDGET_USD),
                    "--fleet-budget", str(2 * BOX_BUDGET_USD), "--lifetime",
                    str(BOX_LIFETIME_MIN), "--target-minutes", str(EXPECTED_MINUTES),
                    "--plan", "devscreen", "--dev-screen"]
    return command


def score_env(decoder: Path) -> dict[str, str]:
    """The PC's scoring pass: our decoder, decodes in memory, the screens' score index (a
    stream scored once, by any screen) and clip cache."""
    env = dict(os.environ)
    env.update({"NC_SCORE_OURS_DECODER": str(decoder), "NC_SCORE_DECODE_IN_MEMORY": "1",
                "NC_SCORE_DIRECT": "1", "NC_BENCH_SCORE_INDEX": str(SCORE_INDEX),
                "NC_BENCH_CLIP_CACHE": str(CLIP_CACHE)})
    return env


def run_step(command: list[str], log: Path, env: dict | None = None) -> int:
    with open(log, "a") as out:
        out.write(f"$ {' '.join(command)}\n")
        out.flush()
        return subprocess.call(command, stdout=out, stderr=subprocess.STDOUT, env=env)


def measure(runs: dict[str, Path], decoder: Path) -> dict[str, str]:
    """Both chips' fleets at once; each chip's streams scored as its fleet ends, c8i first (the
    c8g pass then copies its scores by stream SHA-256). {series: failure} for steps that
    failed."""
    failures: dict[str, str] = {}
    scored_c8i = threading.Event()

    def one(series: str) -> None:
        run = runs[series]
        log = run / "devscreen.log"
        try:
            if run_step(fleet_command("run", run, series), log):
                failures[series] = f"fleet run failed ({log})"
            if series != "c8i":
                scored_c8i.wait()
            if run_step(fleet_command("score", run, series), log, score_env(decoder)):
                failures.setdefault(series, f"scoring failed ({log})")
        finally:
            if series == "c8i":
                scored_c8i.set()
    threads = [threading.Thread(target=one, args=(s,)) for s in runs]
    for t in threads:
        t.start()
    for t in threads:
        t.join()
    return failures


# --- the verdict ---------------------------------------------------------------------------

def clip_quality(points: dict[str, dict], base: str, cand: str) -> dict[str, float | str]:
    """{clip: the candidate's BD-J log rate ratio against the base (the mean over its windows),
    or why it has none}."""
    test, _ = report.curves(report.with_windows(points))
    per_window: dict[str, list[float]] = {}
    out: dict[str, float | str] = {}
    for window in sorted(set(test.get(base, {})) | set(test.get(cand, {}))):
        clip = report.base_clip(window)
        b, c = test.get(base, {}).get(window, []), test.get(cand, {}).get(window, [])
        try:
            if len(b) < bdj.MIN_POINTS or len(c) < bdj.MIN_POINTS:
                raise report.CurveRefusal(f"{window}: {len(b)} base and {len(c)} candidate points")
            bds = [report.clip_bd(c, b, metric).bd_rate_percent for metric in bdj.METRICS]
        except report.CurveRefusal as why:
            out[clip] = str(why)
            continue
        per_window.setdefault(clip, []).append(math.log1p(float(np.mean(bds)) / 100))
    for clip, logs in per_window.items():
        out.setdefault(clip, float(np.mean(logs)))
    return out


def clip_cpu(points: dict[str, dict], base: str, cand: str) -> dict[str, float | str]:
    """{clip: log(candidate CPU-s / base CPU-s) over the rungs both have timed, or why not}.
    Raw CPU time (user + system): each pair ran back to back on one core, so the box's level
    cancels in the ratio."""
    timed: dict[str, dict[str, dict[int, float]]] = {}
    for p in points.values():
        if p.get("untimed") or p["family"] not in (base, cand):
            continue
        timed.setdefault(p["input"], {}).setdefault(p["family"], {})[p["rung"]] = p["cpu_s"]
    out: dict[str, float | str] = {}
    for clip, families in timed.items():
        b, c = families.get(base, {}), families.get(cand, {})
        if not b or set(b) != set(c):
            out[clip] = f"timed rungs differ: base {sorted(b)}, candidate {sorted(c)}"
            continue
        out[clip] = math.log(sum(c.values()) / sum(b.values()))
    return out


def pct(log_ratio: float) -> float:
    return 100 * math.expm1(log_ratio)


def chip_score(quality: dict, cpu: dict, clips: list[str], k: float) -> dict:
    """One chip's figures over `clips` (each with both halves): dJ, dCPU, the score and a
    bootstrap interval of the score over clips."""
    j = np.array([quality[c] for c in clips])
    t = np.array([cpu[c] for c in clips])
    combined = 100 * j + k * 100 * t
    rng = np.random.default_rng(BOOTSTRAP_SEED)
    draws = combined[rng.integers(0, len(clips), size=(BOOTSTRAP_RESAMPLES, len(clips)))]
    lo, hi = np.quantile(draws.mean(axis=1), [(1 - INTERVAL) / 2, (1 + INTERVAL) / 2])
    d_j, d_cpu = pct(float(j.mean())), pct(float(t.mean()))
    return {"clips": len(clips), "dj_pct": d_j, "dcpu_pct": d_cpu, "score": d_j + k * d_cpu,
            "score_low": float(lo), "score_high": float(hi),
            "per_clip": {c: {"dj_pct": pct(quality[c]), "dcpu_pct": pct(cpu[c])} for c in clips}}


def verdict(series_points: dict[str, dict[str, dict]], base: str, cand: str, k: float,
            planned_clips: list[str]) -> dict:
    """The screen's one decision (module doc). `series_points`: {series: {job id: point}} from
    the benchmark report's loader; every series in SERIES must be there."""
    chips, missing = {}, {}
    for series in SERIES:
        points = series_points.get(series)
        if not points:
            missing[series] = {"all": "no timed and scored points"}
            continue
        quality, cpu = clip_quality(points, base, cand), clip_cpu(points, base, cand)
        lacking = {}
        for clip in planned_clips:
            q, t = quality.get(clip, "no quality"), cpu.get(clip, "no CPU")
            if isinstance(q, str) or isinstance(t, str):
                lacking[clip] = "; ".join(x for x in (q, t) if isinstance(x, str))
        if lacking:
            missing[series] = lacking
            continue
        chips[series] = chip_score(quality, cpu, planned_clips, k)
    if missing:
        decision = NO_VERDICT
    elif all(c["score"] < 0 for c in chips.values()):
        decision = IMPROVES
    else:
        decision = DOES_NOT
    return {"verdict": decision, "k": k, "chips": chips, "missing": missing}


def load_points(run: Path) -> dict[str, dict]:
    """{job id: point} of the run's one series, through the benchmark report's checks (V23,
    the references and canaries, V7); empty when the report refuses the series."""
    jobs = {j["id"]: j for j in json.loads((run / "jobs.json").read_text())}
    try:
        return next(iter(report.load_series(run, jobs).values()), {})
    except report.ReportRefusal as why:
        print(f"{run.name}: refused by the report's checks: {why}", flush=True)
        return {}


def run_cost(run: Path) -> float:
    """The boxes' cost estimate (fleet's boxes.jsonl; the AWS ledger books the exact cost)."""
    total = 0.0
    for path in (run / "series").glob("*/boxes.jsonl"):
        total += sum(json.loads(line).get("cost_estimate", 0.0)
                     for line in path.read_text().splitlines() if line.strip())
    return total


def describe(result: dict) -> str:
    lines = [f"verdict: {result['verdict']} (k = {result['k']:.3f}; score = dJ + k dCPU, "
             "below 0 on both chips improves the front)"]
    for series, chip in result["chips"].items():
        lines.append(f"  {series}: dJ {chip['dj_pct']:+.2f}%  dCPU {chip['dcpu_pct']:+.2f}%  "
                     f"score {chip['score']:+.2f} [{chip['score_low']:+.2f}, "
                     f"{chip['score_high']:+.2f}] over {chip['clips']} clips")
    for series, lacking in result["missing"].items():
        for clip, why in lacking.items():
            lines.append(f"  {series} {clip}: missing ({why})")
    return "\n".join(lines)


def screen(a) -> dict:
    """Plan, stage, time and score both chips, then the verdict."""
    started = time.monotonic()
    # the commit whose sources the build is (a Python-only commit shares its parent's build)
    commit = build_cache.canonical(a.commit)
    k, k_source = front_k.resolve(a.codec, a.preset, a.k)
    clips = dev_clips()
    missing = [c["name"] for c in clips if not (DEV_CLIPS / f"{c['name']}.yuv.zst").exists()]
    if missing:
        raise SystemExit(f"the DEV set's clips are not prepared ({len(missing)} missing): "
                         f"python3 tools/bench/devscreen.py clips")
    jobs = screen_jobs(a.codec, a.preset, a.param, a.base_param, clips)
    launch.gate(f"dev screen {a.codec}@{a.preset} ({len(jobs)} encodes per chip, "
                f"{len(SERIES)} boxes)", EXPECTED_MINUTES, EXPECTED_USD, a.justify)
    builds = binaries(commit)
    # before any box (2026-11-28: an unknown parameter was refused only on the box)
    checkrun.check_known(builds["x86_64"], a.codec,
                         levers.pairs_to_dict([*a.base_param, *a.param]))
    name = run_name(a.codec, a.preset, a.param, a.base_param, commit)
    RUNS.mkdir(parents=True, exist_ok=True)
    jobs_path = RUNS / f"{name}.jobs.json"
    jobs_path.write_text(json.dumps(jobs, indent=0) + "\n")
    runs = {s: stage_series(name, s, jobs_path, builds[SERIES[s][0]]) for s in SERIES}
    print(f"dev screen {name}: {len(jobs)} encodes per chip over {len(clips)} clips; "
          f"runs {', '.join(str(r) for r in runs.values())}", flush=True)
    if a.dry_run:  # staged: the boxes' commands, nothing launched
        for series, run in runs.items():
            print("would run: " + " ".join(fleet_command("run", run, series)), flush=True)
        return {"status": "staged", "runs": {s: str(r) for s, r in runs.items()},
                "encodes_per_chip": len(jobs), "commit": commit}
    failures = measure(runs, builds["x86_64"])
    base, cand = f"nanocodec-{a.codec}@{a.preset}", f"nanocodec-{a.codec}@{a.preset}{CAND_SUFFIX}"
    result = verdict({s: load_points(r) for s, r in runs.items()}, base, cand, k,
                     sorted(c["name"] for c in clips))
    result.update({"status": "done", "stage": "devscreen", "codec": a.codec, "preset": a.preset,
                   "params": a.param, "base_params": a.base_param, "commit": commit,
                   "k_source": k_source, "runs": {s: str(r) for s, r in runs.items()},
                   "failures": failures, "encodes_per_chip": len(jobs),
                   "wall_seconds": round(time.monotonic() - started),
                   "cost_usd": round(sum(run_cost(r) for r in runs.values()), 4)})
    for series, run in runs.items():  # a scored stream is not kept (the bench entry's rule)
        fleet.prune(run, series, modes=("cbr",))
    print(describe(result), flush=True)
    print(f"wall {result['wall_seconds']} s, boxes about ${result['cost_usd']:.3f}", flush=True)
    return result


def add_screen_arguments(p: argparse.ArgumentParser) -> None:
    p.add_argument("--codec", required=True)
    p.add_argument("--preset", required=True)
    p.add_argument("--param", action="append", required=True, help="the change, name=value")
    p.add_argument("--base-param", action="append", default=[],
                   help="name=value on both sides: the change is judged on top of it")
    p.add_argument("--commit", default="HEAD", help="the build both families run (default HEAD)")
    p.add_argument("--k", type=float, help="CPU charge (default: the rung's front slope)")
    p.add_argument("--json", type=Path, help="write the result here")
    p.add_argument("--dry-run", action="store_true",
                   help="plan, build and stage both chips' runs; launch nothing")
    launch.add_arguments(p)


def main(argv: list[str] | None = None) -> None:
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    sub = ap.add_subparsers(dest="step", required=True)
    add_screen_arguments(sub.add_parser("screen"))
    sub.add_parser("select")
    sub.add_parser("clips")
    a = ap.parse_args(argv)
    if a.step == "select":
        write_set()
    elif a.step == "clips":
        make_clips()
    else:
        with heartbeat.current():
            result = screen(a)
        if a.json:
            a.json.write_text(json.dumps(result, indent=1) + "\n")


if __name__ == "__main__":
    main()
