#!/usr/bin/env python3
"""The dev screen: changes against their base, each measured as a benchmark run on both chips.

    python3 tools/bench/devscreen.py screen --codec av1 --preset faster --param a.b=1 \\
        [--arm RUNG:a.b=1,c.d=2 ...] [--plan ARMS.json] [--base-param e.f=3 ...] \\
        [--commit HEAD] [--base-commit SHA] [--k K] [--json OUT] [--pool-boxes MAX] [--dry-run]
    python3 tools/bench/devscreen.py screen --codec av1 --arm medium: --arm fast: \\
        --base-commit PARENT --commit SHA      # a code change: the build before against after
    python3 tools/bench/devscreen.py select        # (re)write the DEV clip set, DEV_SET
    python3 tools/bench/devscreen.py select-wide   # the wide sets, WIDE_SETS (16 + 48 clips)
    python3 tools/bench/devscreen.py clips         # its raw clips, DEV_CLIPS (once)
    NC_DEV_SET=eval/clipset/dev-wide-a.json python3 -m nceval.quick ...   # a wide stage

`NC_DEV_SET` names another clip set for `screen`, `judge` and `clips` (give `judge` the same):
the wide sets are the reliability doc's re-check of noise-sized steps
(docs/analysis/screen-reliability-2026-11-29.md section 7.1: 64 clips, 16 first, judged on the
chip-averaged per-clip score); their clips share DEV_CLIPS.

`nceval.quick` runs `screen`; it is the one acceptance path (owner, 2026-11-28: a dev screen
IS a benchmark run). Nothing here times, decodes or scores on its own: it is the benchmark's
tools in a small configuration.

  - **Arms:** every `--arm RUNG:NAME=V,...`, every `--plan` entry and `--preset` with
    `--param` is one screen, all submitted at once and judged as each comes back; each runs on
    top of `--base-param` (a base not yet accepted is a speculative chain's next step).
  - **Plan** (`tools/bench/plan.py`): the rung's benchmark family on the DEV clip set, the full
    CBR ladder (`nceval.rate_ladder`) under the benchmark's conditions (`nceval.fairness`), the
    150-frame window on every clip and the 600-frame window with a key every 150 where the set
    gives one (D7/D8). Two families: the base (the commit at the rung, plus its base
    parameters) and the candidate (the same binary, plus the arm's, family `<base>~cand`). The
    commit's release builds come from aws_cpu_ab's build cache (built once per architecture).
    `--base-commit` gives the base family that commit's build instead: a code change screened
    as the build before against the build after, an arm then needing no parameters
    (`--arm RUNG:`, or `--preset` alone).
  - **Timing** (`devpool.py`: fleet.py's boxes, `box.py`): the chips' warm pools of
    c8i.2xlarge and c8g.2xlarge spot boxes, started by the first screen and stopped when idle;
    one timed encode at a time on the timing CPU, V2/V4/V5/V7/V8/V9 checked, references and
    canaries as the benchmark has them. Each queue unit is one clip of one arm with both
    families' jobs, ordered base, candidate on its first rung, then candidate, base on the next
    (A B, B A, ...), so each pair runs on the same box and core, back to back.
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
from dataclasses import dataclass
from pathlib import Path

import numpy as np

HERE = Path(__file__).resolve().parent
REPO = HERE.parents[1]
sys.path.insert(0, str(HERE))
sys.path.insert(0, str(REPO / "eval"))
sys.path.insert(0, str(REPO / "tools" / "dev"))
import aws_cpu_ab  # noqa: E402
import build_cache  # noqa: E402
import devpool  # noqa: E402  (beside this file)
import fleet  # noqa: E402
import plan  # noqa: E402
import report  # noqa: E402
from nceval import bdj, checkrun, front_k, heartbeat, launch, levers, preset_monotone, rate_ladder  # noqa: E402

DATA = Path(os.environ.get("NC_DATA_ROOT", Path.home() / "nanocodec-data"))
#: The DEV clip set (checked in): fixed, from the dev pool (nceval.pool), never a sealed or
#: held-out clip (owner, 2026-11-28).
DEV_SET = Path(os.environ.get("NC_DEV_SET", REPO / "eval" / "clipset" / "dev-screen.json"))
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
#: A call's expected wall and spend (nceval.launch): on warm pools a few minutes and the
#: boxes' share; a call that starts the pools adds their launch (~2 min) and, after the last
#: screen, their idle stop (12 boxes x 20 min x ~$0.07/h ~ $0.28).
EXPECTED_MINUTES = 8.0
EXPECTED_USD = 0.5
#: How long a screen waits for its pool to route its runs, and how often it looks.
#: How long a screen waits for its pool to route it. A shared pool's queue can hold every
#: chain's speculative arms (2026-11-28: ~140 requests a chip, ~70 min), so 60 min gave up
#: on requests still in the queue; they stay queued and route later either way.
WAIT_MINUTES = 240
POLL_S = 5
#: Pool starts one screen may make while it waits (a driver that ends before routing it: an
#: idle stop racing the request, or boxes that cannot launch).
POOL_STARTS = 2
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


#: The wide sets (`select-wide`): the dev pool's class mix over 64 clips in two stages, 16 then
#: 48, disjoint from the 12-clip DEV set's clips and families (the replay was accepted on those).
#: Texture has 2 in the second stage, crowd one more: the pool's other texture clips decode short.
WIDE_SETS = {"dev-wide-a": {"crowd": 3, "static": 3, "pan": 2, "videocall": 3, "lowlight": 2,
                            "bodycam": 1, "texture": 1, "drone": 1},
             "dev-wide-b": {"crowd": 10, "static": 9, "pan": 9, "videocall": 7, "lowlight": 6,
                            "bodycam": 4, "texture": 2, "drone": 1}}
#: The share of a class's wide clips coded at the long window, where the clip is long enough
#: (about 26 of 64 in the reliability doc; the pool has fewer long clips in some classes).
WIDE_LONG_SHARE = 0.4
#: Pool clips a wide set leaves out, with the reason.
WIDE_EXCLUDED = {"pool_barscene": "decodes to 144 frames, not the 150 the pool lists",
                 "pool_barscene_pristine": "decodes to 144 frames, not the 150 the pool lists",
                 "external_antare_box_bwc_720p": "decodes to 100 frames, not the 150 the pool lists",
                 "texture_aerial3200_720p": "decodes to 130 frames, not the 150 the pool lists",
                 "texture_stockholm_360p": "decodes to 130 frames, not the 150 the pool lists",
                 "texture_tunnelflag_720p": "decodes to 130 frames, not the 150 the pool lists"}


def select_wide(pool: list) -> dict[str, list[dict]]:
    """{set name: clips}: per class, grade A first, then the most frames, then the name; one
    clip per source family over both sets, none of the DEV set's clips or families; each
    stage's first WIDE_LONG_SHARE of a class's clips with the long window's frames coded at it."""
    dev = json.loads((REPO / "eval" / "clipset" / "dev-screen.json").read_text())["clips"]
    families = {c["family"] for c in dev}
    names = {c["name"] for c in dev}
    out: dict[str, list[dict]] = {}
    for set_name, counts in WIDE_SETS.items():
        chosen = []
        for content_class, count in counts.items():
            members = sorted((c for c in pool if c.content_class == content_class
                              and whole_ladder(c) and c.name not in names
                              and c.name not in WIDE_EXCLUDED),
                             key=lambda c: (c.grade != "A", -c.frames, c.name))
            longs = round(WIDE_LONG_SHARE * count)
            taken = 0
            for clip in members:
                if taken == count:
                    break
                if clip.family in families:
                    continue
                long_window = taken < longs and clip.frames >= LONG
                chosen.append({"name": clip.name, "width": clip.width, "height": clip.height,
                               "fps": clip.fps, "source_kbps": round(clip.source_kbps, 1),
                               "content_class": content_class,
                               "frames_available": LONG if long_window else SHORT,
                               "family": clip.family, "grade": clip.grade})
                families.add(clip.family)
                taken += 1
            if taken < count:
                raise SystemExit(f"{set_name}: the dev pool has {taken} usable {content_class} "
                                 f"clips, not {count}")
        check_unsealed(chosen)
        out[set_name] = chosen
    return out


def write_wide_sets() -> None:
    for set_name, clips in select_wide(pool_clips()).items():
        path = REPO / "eval" / "clipset" / f"{set_name}.json"
        path.write_text(json.dumps({
            "name": set_name,
            "_comment": "A wide dev-screen stage (tools/bench/devscreen.py select-wide; "
                        "NC_DEV_SET): the dev pool's class mix, disjoint from dev-screen.json, "
                        "never a sealed or held-out clip.",
            "clips": clips}, indent=1) + "\n")
        print(f"{len(clips)} clips ({sum(c['frames_available'] == LONG for c in clips)} long) "
              f"-> {path}")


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


@dataclass(frozen=True)
class Arm:
    """One screen: a candidate (`params`) against its base (`base_params`) at `preset`."""
    preset: str
    params: tuple[str, ...]
    base_params: tuple[str, ...] = ()

    @staticmethod
    def parse(spec: str, base_params: list[str], code_change: bool = False) -> "Arm":
        """`RUNG:name=value,name=value` (`--arm`), on top of the global `--base-param`; with
        `code_change` (`--base-commit`) `RUNG:` alone, the two builds at the same values."""
        preset, _, params = spec.partition(":")
        if not preset or not (params or code_change):
            raise SystemExit(f"--arm {spec!r}: give RUNG:name=value[,name=value...]")
        return Arm(preset, tuple(params.split(",")) if params else (), tuple(base_params))


def arms_of(a) -> list[Arm]:
    """The call's screens: `--arm` (repeated), `--plan` (a JSON list of {"preset", "params",
    "base_params"}) and `--preset` with `--param` (with `--base-commit`, `--preset` alone),
    each on top of `--base-param`."""
    code_change = bool(a.base_commit)
    arms = [Arm.parse(spec, a.base_param, code_change) for spec in a.arm]
    if a.plan:
        arms += [Arm(e["preset"], tuple(e["params"]), tuple([*a.base_param,
                                                             *e.get("base_params", [])]))
                 for e in json.loads(Path(a.plan).read_text())]
    if a.param or (code_change and a.preset):
        if not a.preset:
            raise SystemExit("--param needs --preset (or give --arm RUNG:name=value)")
        arms.append(Arm(a.preset, tuple(a.param), tuple(a.base_param)))
    if not arms:
        raise SystemExit("nothing to screen: give --preset with --param, --arm or --plan")
    return arms


def run_name(codec: str, arm: Arm, commit: str, base_commit: str | None = None) -> str:
    digest = hashlib.sha256(json.dumps([commit, arm.params, arm.base_params, base_commit]
                                       if base_commit else [commit, arm.params, arm.base_params]
                                       ).encode()
                            ).hexdigest()[:8]
    stamp = datetime.datetime.now(datetime.timezone.utc).strftime("%Y%m%d-%H%M%S")
    return f"{stamp}-{codec}-{arm.preset}-{digest}"


def binaries(commit: str) -> dict[str, Path]:
    """{machine: the commit's release build} (tools/dev/aws_cpu_ab.release_build: built once
    per commit and architecture on the build box, then kept in its BUILD_CACHE)."""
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


def chip_jobs(jobs: list[dict], name: str, commit: str, binary: Path,
              base: tuple[str, Path] | None = None) -> list[dict]:
    """A screen's jobs on one chip: ids under the screen's name (a pool holds many screens),
    and the chip's build of `commit`, which the pool sends to its boxes (devpool); with `base`
    (`--base-commit`: its commit and the chip's build of it) the base family's jobs run that."""
    sides = {True: (commit, binary, fleet.sha256(binary))}
    sides[False] = (*base, fleet.sha256(base[1])) if base else sides[True]
    out = []
    for j in jobs:
        side_commit, side_binary, digest = sides[j.get("family", "").endswith(CAND_SUFFIX)]
        out.append({**j, "id": f"{name}/{j['id']}",
                    "argv": [f"{{BIN}}/nanocodec-{side_commit[:12]}", *j["argv"][1:]],
                    "binary_source": str(side_binary), "binary_sha256": digest})
    return out


def make_run(name: str, series: str, jobs: list[dict]) -> Path:
    """One chip's run directory, as the scoring pass and the report read it: its jobs and its
    clips (links to the DEV set's)."""
    run = RUNS / f"{name}-{series}"
    (run / "stage" / "clips").mkdir(parents=True)
    (run / "series" / series).mkdir(parents=True)
    (run / "jobs.json").write_text(json.dumps(jobs, indent=0) + "\n")
    for clip in sorted({j["input"] for j in jobs}):
        (run / "stage" / "clips" / f"{clip}.yuv.zst").symlink_to(
            (DEV_CLIPS / f"{clip}.yuv.zst").resolve())
    return run



#: Each run's arm, written beside its jobs so `judge` can take the run up again.
ARM_FILE = "arm.json"


def write_arm(run: Path, codec: str, arm: Arm, commit: str, base_commit: str | None) -> None:
    (run / ARM_FILE).write_text(json.dumps({
        "codec": codec, "preset": arm.preset, "params": list(arm.params),
        "base_params": list(arm.base_params), "commit": commit, "base_commit": base_commit},
        indent=1) + "\n")


def tool_commit(job: dict) -> str:
    """The commit a job's build is (chip_jobs names the tool `nanocodec-<commit[:12]>`)."""
    return job["argv"][0].rsplit("nanocodec-", 1)[1]


def read_arm(run: Path) -> dict:
    """A run's arm: its `arm.json`, or for a run written before it existed, recovered from its
    jobs: the candidate's argv is the base's plus the arm's parameters, and the base's is the
    rung's plain benchmark argv plus the base parameters."""
    if (run / ARM_FILE).exists():
        return json.loads((run / ARM_FILE).read_text())
    jobs = {j["id"]: j for j in json.loads((run / "jobs.json").read_text())}
    base = next(j for j in jobs.values() if not j["family"].endswith(CAND_SUFFIX))
    cand = jobs[base["id"].replace(base["family"], base["family"] + CAND_SUFFIX, 1)]
    codec, preset = base["codec"], base["family"].split("@", 1)[1]
    plain = {j["id"]: j for j in screen_jobs(codec, preset, [], [], dev_clips())}
    plain_argv = plain[base["id"].split("/", 1)[1]]["argv"]
    base_tail, cand_tail = base["argv"][len(plain_argv):], cand["argv"][len(base["argv"]):]
    if base["argv"][1:len(plain_argv)] != plain_argv[1:] or cand["argv"][1:len(base["argv"])] \
            != base["argv"][1:]:
        raise SystemExit(f"{run}: its jobs do not follow the screen's argv layout")
    commit, base_commit = tool_commit(cand), tool_commit(base)
    return {"codec": codec, "preset": preset, "params": cand_tail[1::2],
            "base_params": base_tail[1::2], "commit": commit,
            "base_commit": base_commit if base_commit != commit else None}


def resume(a) -> dict:
    """Take up screens already submitted (their pool requests still queued, the calling process
    gone): adopt their requests (a pool started since drops a request whose screen ended, and
    removes its streams), wait for each arm's runs to be routed, then judge them as `screen`
    would."""
    def screen_name(run: str) -> str:
        name = Path(run).name
        for series in SERIES:
            name = name.removesuffix(f"-{series}")
        return name
    names = sorted({screen_name(r) for r in a.runs})
    by_commit: dict[tuple, list] = {}
    for name in names:
        runs = {s: RUNS / f"{name}-{s}" for s in SERIES}
        arm = read_arm(runs["c8i"])
        for series, run in runs.items():  # a pool that restarts codes them again
            devpool.adopt(series, run)
        a.codec = arm["codec"]
        by_commit.setdefault((arm["commit"], arm["base_commit"]), []).append(
            (Arm(arm["preset"], tuple(arm["params"]), tuple(arm["base_params"])), runs))
    pool = {"boxes": a.pool_boxes, "idle_minutes": a.idle_minutes}
    clips, results = dev_clips(), []
    for (commit, base_commit), submitted in by_commit.items():
        commit = build_cache.canonical(commit)
        a.base_commit_canonical = build_cache.canonical(base_commit) if base_commit else None
        print(f"resuming {len(submitted)} arm(s) of {commit[:12]}", flush=True)
        results += judge_all(a, submitted, commit, binaries(commit), clips, pool)
    return {"status": "done", "stage": "devscreen", "codec": a.codec, "arms": results,
            "ladders": ladder_choices(results)}

# --- the stages ----------------------------------------------------------------------------

def score_command(run: Path, series: str) -> list[str]:
    return ["systemd-run", "--user", "--scope", "--quiet", "-p", f"MemoryMax={DRIVER_MEMORY}",
            sys.executable, str(HERE / "fleet.py"), "score", str(run), "--series", series]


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


def wait_routed(run: Path, series: str, pool: dict) -> str | None:
    """Wait for the pool to route the run (devpool.POOL_DONE), restarting the chip's pool if
    its driver ended first (an idle stop racing the request); a failure's reason, or None."""
    deadline, starts = time.monotonic() + WAIT_MINUTES * 60, 0
    while not devpool.done(run, series):
        if time.monotonic() > deadline:
            return f"the {series} pool did not finish in {WAIT_MINUTES} min"
        if devpool.running(series):
            # a pool is up (ours or one restarted by another): only pools that cannot come up
            # in a row count (2026-11-29: two deliberate restarts failed queued screens)
            starts = 0
        else:
            if starts == POOL_STARTS:  # its boxes cannot launch: no endless restarts
                return (f"the {series} pool ended {starts} times without routing it (its log: "
                        f"{devpool.pool_dir(series) / 'pool.log'})")
            devpool.ensure(series, **pool)
            starts += 1
        time.sleep(POLL_S)
    quarantined = json.loads((devpool.series_dir(run, series) / devpool.DONE_MARK).read_text()
                             )["quarantined"]
    return f"{len(quarantined)} jobs failed on two boxes" if quarantined else None


def measure(runs: dict[str, Path], decoder: Path, pool: dict) -> dict[str, str]:
    """One screen's two chips: each routed by its pool, then scored, c8i first (the c8g pass
    then copies its scores by stream SHA-256). {series: failure} for steps that failed."""
    failures: dict[str, str] = {}
    scored_c8i = threading.Event()
    if "c8i" not in runs:  # a retry of one chip's clips (`retry_missing`)
        scored_c8i.set()

    def one(series: str) -> None:
        run = runs[series]
        log = run / "devscreen.log"
        try:
            why = wait_routed(run, series, pool)
            if why:  # nothing routed to score: the arm has no verdict on this chip
                failures[series] = why
                return
            if series != "c8i":
                scored_c8i.wait()
            if run_step(score_command(run, series), log, score_env(decoder)):
                failures[series] = f"scoring failed ({log})"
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
    cancels in the ratio. A rung one side lacks a time for (its job quarantined, or timed out
    of a refused window) is left out of both sides: the ratio stays paired (2026-11-29: an
    exact-match rule gave NO VERDICT for a whole screen over one missing time)."""
    timed: dict[str, dict[str, dict[int, float]]] = {}
    for p in points.values():
        if p.get("untimed") or p["family"] not in (base, cand):
            continue
        timed.setdefault(p["input"], {}).setdefault(p["family"], {})[p["rung"]] = p["cpu_s"]
    out: dict[str, float | str] = {}
    for clip, families in timed.items():
        b, c = families.get(base, {}), families.get(cand, {})
        common = set(b) & set(c)
        if not common:
            out[clip] = f"no rung timed on both sides: base {sorted(b)}, candidate {sorted(c)}"
            continue
        out[clip] = math.log(sum(c[r] for r in common) / sum(b[r] for r in common))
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
    resample = rng.integers(0, len(clips), size=(BOOTSTRAP_RESAMPLES, len(clips)))
    bounds = [(1 - INTERVAL) / 2, (1 + INTERVAL) / 2]
    lo, hi = np.quantile(combined[resample].mean(axis=1), bounds)
    j_lo, j_hi = np.quantile((100 * j)[resample].mean(axis=1), bounds)
    d_j, d_cpu = pct(float(j.mean())), pct(float(t.mean()))
    return {"clips": len(clips), "dj_pct": d_j, "dcpu_pct": d_cpu, "score": d_j + k * d_cpu,
            "score_low": float(lo), "score_high": float(hi),
            "dj_low": float(j_lo), "dj_high": float(j_hi),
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
        return next(iter(report.load_series(run, jobs, divergence=report.DEV_REFERENCE_DIVERGENCE).values()), {})
    except report.ReportRefusal as why:
        print(f"{run.name}: refused by the report's checks: {why}", flush=True)
        return {}


def describe(result: dict) -> str:
    lines = [f"{result['codec']}@{result['preset']} {' '.join(result['params'])}"
             + (f" on {' '.join(result['base_params'])}" if result["base_params"] else "")
             + f": {result['verdict']} (k = {result['k']:.3f}; score = dJ + k dCPU, below 0 "
             "on both chips improves the front)"]
    for series, chip in result["chips"].items():
        lines.append(f"  {series}: dJ {chip['dj_pct']:+.2f}%  dCPU {chip['dcpu_pct']:+.2f}%  "
                     f"score {chip['score']:+.2f} [{chip['score_low']:+.2f}, "
                     f"{chip['score_high']:+.2f}] over {chip['clips']} clips")
    for series, lacking in result["missing"].items():
        for clip, why in lacking.items():
            lines.append(f"  {series} {clip}: missing ({why})")
    return "\n".join(lines)


#: The suffix of a screen's one re-request of the clips a chip lacks (`retry_missing`).
RETRY_SUFFIX = "-retry"


def retry_missing(runs: dict[str, Path], missing: dict[str, dict], decoder: Path,
                  pool: dict) -> tuple[dict[str, dict], dict[str, str]]:
    """Code once more, for both arms, the clips a chip lacks quality or CPU for (owner,
    2026-11-29: never score over fewer clips, which drops a content class), and give each
    chip's points with those clips' points replaced by the retry's: ({series: points},
    {series: failure}). A whole-chip miss ("all") is not retried here."""
    retry_runs, retried = {}, {}
    for series, lacking in missing.items():
        if "all" in lacking or series not in runs:
            continue
        run = runs[series]
        name = run.name.removesuffix(f"-{series}") + RETRY_SUFFIX
        target = RUNS / f"{name}-{series}"
        prefix = run.name.removesuffix(f"-{series}") + "/"
        jobs = [{**j, "id": name + "/" + j["id"].removeprefix(prefix)}
                for j in json.loads((run / "jobs.json").read_text()) if j["input"] in lacking]
        if not jobs:
            continue
        if not target.exists():
            make_run(name, series, jobs)
            (target / ARM_FILE).write_text((run / ARM_FILE).read_text()
                                           if (run / ARM_FILE).exists() else "{}")
            devpool.submit(series, target, jobs)
        else:
            devpool.adopt(series, target)
        print(f"{run.name}: re-requesting {len(jobs)} jobs of {sorted(lacking)} once", flush=True)
        retry_runs[series], retried[series] = target, set(lacking)
    failures = measure(retry_runs, decoder, pool) if retry_runs else {}
    points = {}
    for series, run in runs.items():
        own = load_points(run)
        if series in retry_runs:
            own = {i: p for i, p in own.items() if p["input"] not in retried[series]}
            own.update(load_points(retry_runs[series]))
            if devpool.done(retry_runs[series], series):  # scored streams are not kept
                fleet.prune(retry_runs[series], series, modes=("cbr",))
        points[series] = own
    return points, failures


def judge(a, arm: Arm, commit: str, runs: dict[str, Path], builds: dict[str, Path],
          clips: list[dict], pool: dict) -> dict:
    """One arm, once its jobs are submitted: routed, scored, judged, its streams pruned. A
    chip lacking some clips re-requests them once (`retry_missing`) before NO VERDICT."""
    started = time.monotonic()
    k, k_source = front_k.resolve(a.codec, arm.preset, a.k)
    failures = measure(runs, builds["x86_64"], pool)
    base = f"nanocodec-{a.codec}@{arm.preset}"
    planned = sorted(c["name"] for c in clips)
    result = verdict({s: load_points(r) for s, r in runs.items()}, base, base + CAND_SUFFIX, k,
                     planned)
    if result["missing"]:
        points, retry_failures = retry_missing(runs, result["missing"], builds["x86_64"], pool)
        failures.update({f"{s} retry": why for s, why in retry_failures.items()})
        result = verdict(points, base, base + CAND_SUFFIX, k, planned)
        result["retried"] = True
    result.update({"status": "done", "stage": "devscreen", "codec": a.codec,
                   "preset": arm.preset, "params": list(arm.params),
                   "base_params": list(arm.base_params), "commit": commit,
                   "base_commit": a.base_commit_canonical, "k_source": k_source,
                   "runs": {s: str(r) for s, r in runs.items()}, "failures": failures,
                   "wall_seconds": round(time.monotonic() - started)})
    print(describe(result), flush=True)
    for series, run in runs.items():  # a scored stream is not kept (the bench entry's rule)
        if devpool.done(run, series):  # an unrouted run has no streams here yet
            fleet.prune(run, series, modes=("cbr",))
    return result


def record(a, result: dict) -> None:
    """With --record, the arm's ledger row as soon as it is judged (nceval.quick's rows): a
    call that is killed or still waiting on other arms has recorded what it judged
    (2026-11-29: rows written only at a call's end were missing for hours)."""
    if getattr(a, "record", False):
        from nceval import quick
        levers.record(quick.ledger_rows({"arms": [result]}, str(a.json)), "nceval.quick")


def judge_all(a, submitted: list[tuple[Arm, dict[str, Path]]], commit: str,
              builds: dict[str, Path], clips: list[dict], pool: dict) -> list[dict]:
    """Every arm judged in its own thread; an arm whose judgement raises is NO VERDICT with
    the reason, and the other arms go on (2026-11-28: one timeout crashed a 12-arm call)."""
    results: list[dict | None] = [None] * len(submitted)

    def one(index: int) -> None:
        arm, runs = submitted[index]
        try:
            results[index] = judge(a, arm, commit, runs, builds, clips, pool)
            record(a, results[index])
        except (Exception, SystemExit) as why:  # noqa: BLE001 (reported in the result)
            print(f"{arm.preset} {' '.join(arm.params)}: judgement failed: {why!r}", flush=True)
            results[index] = {"status": "failed", "verdict": NO_VERDICT, "codec": a.codec,
                              "preset": arm.preset, "params": list(arm.params),
                              "base_params": list(arm.base_params), "commit": commit,
                              "base_commit": a.base_commit_canonical, "chips": {},
                              "missing": {"all": repr(why)},
                              "runs": {s: str(r) for s, r in runs.items()}}
    threads = [threading.Thread(target=one, args=(i,)) for i in range(len(submitted))]
    for t in threads:
        t.start()
    for t in threads:
        t.join()
    return [r for r in results if r is not None]


def screen(a) -> dict:
    """Every arm planned, submitted to both chips' pools at once, then each judged as its own
    runs come back ({"arms": [result, ...]})."""
    started = time.monotonic()
    # the commit whose sources the build is (a Python-only commit shares its parent's build)
    commit = build_cache.canonical(a.commit)
    a.base_commit_canonical = build_cache.canonical(a.base_commit) if a.base_commit else None
    if a.base_commit_canonical == commit:
        raise SystemExit(f"--base-commit {a.base_commit} builds the same binary as --commit")
    arms = arms_of(a)
    for arm in arms:  # before any box or build: a rung without a front slope is refused
        front_k.resolve(a.codec, arm.preset, a.k)
    clips = dev_clips()
    missing = [c["name"] for c in clips if not (DEV_CLIPS / f"{c['name']}.yuv.zst").exists()]
    if missing:
        raise SystemExit(f"the DEV set's clips are not prepared ({len(missing)} missing): "
                         f"python3 tools/bench/devscreen.py clips")
    planned = {arm: screen_jobs(a.codec, arm.preset, list(arm.params), list(arm.base_params),
                                clips) for arm in arms}
    encodes = sum(len(j) for j in planned.values())
    sizing = f"at most {a.pool_boxes}" if a.pool_boxes else "auto-sized"
    launch.gate(f"dev screen {a.codec}: {len(arms)} arm(s), {encodes} encodes per chip on the "
                f"warm pools ({sizing} boxes)", EXPECTED_MINUTES, EXPECTED_USD, a.justify)
    builds = binaries(commit)
    base_builds = binaries(a.base_commit_canonical) if a.base_commit_canonical else None
    # before any box (2026-11-28: an unknown parameter was refused only on the box)
    for arm in arms:
        for side in (builds, base_builds or builds):
            checkrun.check_known(side["x86_64"], a.codec,
                                 levers.pairs_to_dict([*arm.base_params, *arm.params]))
    RUNS.mkdir(parents=True, exist_ok=True)
    pool = {"boxes": a.pool_boxes, "idle_minutes": a.idle_minutes}
    submitted = []
    for arm, jobs in planned.items():
        name = run_name(a.codec, arm, commit, a.base_commit_canonical)
        runs = {}
        for series, (machine, _) in SERIES.items():
            base = (a.base_commit_canonical, base_builds[machine]) if base_builds else None
            chip = chip_jobs(jobs, name, commit, builds[machine], base)
            runs[series] = make_run(name, series, chip)
            write_arm(runs[series], a.codec, arm, commit, a.base_commit_canonical)
            if not a.dry_run:
                devpool.submit(series, runs[series], chip)
        submitted.append((arm, runs))
        print(f"dev screen {name}: {len(jobs)} encodes per chip over {len(clips)} clips",
              flush=True)
    if a.dry_run:  # planned and written: nothing submitted, no pool started
        return {"status": "staged", "commit": commit, "arms": [
            {"preset": arm.preset, "params": list(arm.params), "runs": {
                s: str(r) for s, r in runs.items()}} for arm, runs in submitted]}
    for series, (machine, _) in SERIES.items():
        devpool.stage(series, builds[machine], X264[machine],
                      sorted(DEV_CLIPS.glob("*.yuv.zst")))
        devpool.ensure(series, **pool)
    results = judge_all(a, submitted, commit, builds, clips, pool)
    wall = round(time.monotonic() - started)
    print(f"{len(arms)} arm(s) in {wall} s", flush=True)
    ladders = ladder_choices(results)
    return {"status": "done", "stage": "devscreen", "codec": a.codec, "commit": commit,
            "wall_seconds": wall, "arms": results, "ladders": ladders}


def ladder_choices(results: list[dict]) -> list[dict]:
    """For each change judged at two or more rungs, whether its passing rungs are monotone
    along the ladder and, if not, the nearest monotone assignment and its summed score loss
    (nceval.preset_monotone; owner, 2026-11-29: the monotone choice is the default)."""
    by_change: dict[tuple[str, ...], list[preset_monotone.RungResult]] = {}
    for result in results:
        chips = result.get("chips") or {}
        if result.get("verdict") == NO_VERDICT or len(chips) < len(SERIES):
            continue
        by_change.setdefault(tuple(result["params"]), []).append(preset_monotone.RungResult(
            result["preset"], max(c["score"] for c in chips.values()),
            result["verdict"] == IMPROVES,
            sum(c["dcpu_pct"] for c in chips.values()) / len(chips)))
    out = []
    for params, rungs in by_change.items():
        if len({r.rung for r in rungs}) < 2:
            continue
        choice = preset_monotone.choose(rungs)
        print(f"ladder {' '.join(params)}: {choice.describe()}", flush=True)
        out.append({"params": list(params), "monotone": choice.monotone,
                    "passing": sorted(choice.passing, key=preset_monotone.LADDER.index),
                    "monotone_on": sorted(choice.on, key=preset_monotone.LADDER.index),
                    "toward": choice.toward, "summed_score_loss": choice.loss})
    return out


def add_screen_arguments(p: argparse.ArgumentParser) -> None:
    p.add_argument("--codec", required=True)
    p.add_argument("--preset", help="the rung of --param")
    p.add_argument("--param", action="append", default=[], help="the change, name=value")
    p.add_argument("--arm", action="append", default=[], metavar="RUNG:NAME=V[,NAME=V]",
                   help="one more screen, at its own rung (repeatable; all run at once)")
    p.add_argument("--plan", help="a JSON list of arms: {\"preset\", \"params\", "
                                  "\"base_params\"}")
    p.add_argument("--base-param", action="append", default=[],
                   help="name=value on both sides of every arm: the change is judged on top of "
                        "it (a base not yet accepted: a speculative chain's next step)")
    p.add_argument("--commit", default="HEAD", help="the build both families run (default HEAD)")
    p.add_argument("--base-commit", help="the base family's build instead (a code change: the "
                                         "build before against --commit's, the same values)")
    p.add_argument("--k", type=float, help="CPU charge (default: each rung's front slope)")
    p.add_argument("--json", type=Path, help="write the result here")
    p.add_argument("--record", action="store_true",
                   help="write each arm's lever-ledger row as it is judged (nceval.quick)")
    p.add_argument("--dry-run", action="store_true",
                   help="plan, build and write the runs; submit nothing, start no pool")
    p.add_argument("--pool-boxes", type=int, default=None,
                   help="most timing boxes per chip when this call starts a pool (default: "
                        "devpool.MAX_BOXES; the pool sizes itself below it)")
    p.add_argument("--idle-minutes", type=float, default=devpool.IDLE_MINUTES,
                   help="a pool this call starts stops after this long with no work")
    launch.add_arguments(p)


def main(argv: list[str] | None = None) -> None:
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    sub = ap.add_subparsers(dest="step", required=True)
    add_screen_arguments(sub.add_parser("screen"))
    judge_p = sub.add_parser("judge", help="take up screens already submitted (resume)")
    judge_p.add_argument("runs", nargs="+", help="run names or directories (either chip's, "
                                                 "or the name without the chip)")
    judge_p.add_argument("--k", type=float, help="CPU charge (default: each rung's front slope)")
    judge_p.add_argument("--json", type=Path, help="write the result here")
    judge_p.add_argument("--record", action="store_true",
                         help="write each arm's lever-ledger row as it is judged")
    judge_p.add_argument("--pool-boxes", type=int, default=None)
    judge_p.add_argument("--idle-minutes", type=float, default=devpool.IDLE_MINUTES)
    sub.add_parser("select")
    sub.add_parser("select-wide")
    sub.add_parser("clips")
    a = ap.parse_args(argv)
    if a.step == "select":
        write_set()
    elif a.step == "select-wide":
        write_wide_sets()
    elif a.step == "clips":
        make_clips()
    else:
        with heartbeat.current():
            result = resume(a) if a.step == "judge" else screen(a)
        if a.json:
            a.json.write_text(json.dumps(result, indent=1) + "\n")


if __name__ == "__main__":
    main()
