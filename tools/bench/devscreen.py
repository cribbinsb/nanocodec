#!/usr/bin/env python3
"""The dev screen: changes against their base, each measured as a benchmark run on both chips.

    python3 tools/bench/devscreen.py screen --codec av1 --preset faster --param a.b=1 \\
        [--arm RUNG:a.b=1,c.d=2 ...] [--plan ARMS.json] [--both-param e.f=3 ...] \\
        [--commit HEAD] [--base-commit SHA] [--k K] [--key-size | --unify] [--draw SEED] \\
        [--disjoint-from RESULT.json] [--fast-loop [--timed-fast-loop]] [--json OUT]
        [--pool-boxes MAX] [--dry-run]
    python3 tools/bench/devscreen.py screen --codec av1 --arm medium: --arm fast: \\
        --base-commit PARENT --commit SHA      # a code change: the build before against after
    python3 tools/bench/devscreen.py judge RUN [RUN ...]   # take up screens already submitted
    python3 tools/bench/devscreen.py select        # (re)write the fast loop's DEV clip set
    python3 tools/bench/devscreen.py clips         # its raw clips, DEV_CLIPS (once)
    python3 tools/bench/devscreen.py screen --codec av1 --preset medium --param rate.x=1 \
        --fast-loop --long-window        # key / rate ideas on long windows at both key shares
    python3 tools/bench/devscreen.py select-long   # (re)write the long set (longwindow.py)

`nceval.quick` runs `screen`; it is the one adoption path (owner, 2026-11-28: a dev screen IS
a benchmark run; 2026-11-29: "improve the methodology so it's reliable"). Nothing here times,
decodes or scores on its own: it is the benchmark's tools in a small configuration.

  - **Arms:** every `--arm RUNG:NAME=V,...`, every `--plan` entry and `--preset` with
    `--param` is one screen, all submitted at once and judged as each comes back; each runs on
    top of `--both-param` (alias `--base-param`: on both sides, both builds with
    `--base-commit`; a base not yet accepted is a speculative chain's next step).
  - **Clips (`draw`):** a draw of the dev pool, one clip per source family, classes in the
    pool's mix, never a sealed or held-out clip, every ladder rung within the 50 % cap; a clip
    of 600 frames or more is coded at the long window. The draw rotates daily (`--draw`, the
    UTC date by default); `--disjoint-from` leaves out every family an earlier result used (a
    fresh confirmation against the winner's curse). Its raw clips are made on first use.
  - **Plan** (`tools/bench/plan.py`): the rung's benchmark family on those clips, the full
    CBR ladder (`nceval.rate_ladder`) under the benchmark's conditions (`nceval.fairness`), the
    150-frame window on every clip and the 600-frame window with a key every 150 on the long
    ones (D7/D8). Two families: the base (the commit at the rung, plus its base parameters)
    and the candidate (the same binary, plus the arm's, family `<base>~cand`). The commit's
    release builds come from aws_cpu_ab's build cache (built once per architecture).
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
  - **Figures** (`verdict`): per chip and clip, dJ (the BD-J of the candidate against the
    base, the mean of the clip's windows) and dCPU (the log ratio of CPU-seconds, user +
    system, over the clip's ladder), both from the same timed encodes; k is the rung's front
    slope (`nceval.front_k`). NO VERDICT when any clip lacks its quality or its CPU on a chip.
    A clip whose base curve breaks the rules, or whose two curves' quality ranges do not touch
    on a metric, leaves the view for both arms (the report's V14 and common set), recorded
    with its direction; over MAX_OUT_OF_VIEW_FRACTION of the draw out of view is NO VERDICT,
    and so is any clip dropped with the candidate below the base (WORSE_KINDS), with a LOOK.
  - **Decision** (`nceval.adoption`): stage 1 codes adoption.STAGES[0] clips and stops a
    candidate whose chip-averaged mean score is not below 0; stage 2 codes the rest of the
    draw, and the candidate IMPROVES THE FRONT only when the one-sided 95 % upper bound of the
    mean score over all its clips is below 0 and each chip's mean is below 0 (`--key-size`:
    below adoption.KEY_SIZE_ALLOWANCE; `--unify`, a unification move: below
    adoption.UNIFY_ALLOWANCE). A clip worse by more than adoption.WORST_CLIP_DJ_PCT
    in dJ is flagged by name for a look; it never decides.
  - **Fast loop (`--fast-loop`):** the fixed 12-clip DEV set (`eval/clipset/dev-screen.json`,
    or NC_DEV_SET), one stage, ranked by the score on each chip: FAST LOOP BETTER or WORSE,
    for ranking ideas only, never an adoption (12 clips accept half of all null changes). By
    default its CPU is instructions, not time (owner, 2026-12-02): every job coded untimed
    under the CPU's instruction counter (`perf stat`), on this PC's general cores, never the
    timing cores (localscreen.py `fastloop`), ranked FAST_BETTER_INSTR / FAST_WORSE_INSTR.
    `--timed-fast-loop` times it instead (with `--local` on the timing cores, else the chips).
  - **Long windows (`--fast-loop --long-window`, longwindow.py):** the fast loop on the fixed
    long set, each arm once per key share (1/150 on 600 frames, 1/300 on 900), judged on that
    window alone, with a key report (first and periodic keys' bytes and quality) from the same
    points' stored scores: the one way to rank key and rate-control ideas on long windows.
  - **Local mode (`--local`, localscreen.py; owner, 2026-12-01):** the same draw, plan,
    scoring and decision with one series, `pc`, in place of the chips: every encode timed on
    this PC's reserved timing cores, a matched subset's perf instruction counts checking
    the times (a gap gives localscreen.PAID_REQUIRED), no boxes and no spend.
"""

from __future__ import annotations

import argparse
import dataclasses
import datetime
import fcntl
import hashlib
import json
import math
import os
import random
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
import localscreen  # noqa: E402
import longwindow  # noqa: E402
import plan  # noqa: E402
import report  # noqa: E402
from nceval import (adoption, bdj, checkrun, front_k, heartbeat, launch, levers,  # noqa: E402
                    preset_monotone, rate_ladder)

DATA = Path(os.environ.get("NC_DATA_ROOT", Path.home() / "nanocodec-data"))
#: The fast loop's DEV clip set (checked in): fixed, from the dev pool (nceval.pool), never a
#: sealed or held-out clip (owner, 2026-11-28). Adoption draws its clips instead (`draw`).
DEV_SET = Path(os.environ.get("NC_DEV_SET", REPO / "eval" / "clipset" / "dev-screen.json"))
#: The screens' durable home: the raw clips (every set's and draw's, by name, with their
#: frame counts in CLIP_FRAMES), the runs, the score index.
HOME = DATA / "bench" / "devscreen"
DEV_CLIPS = HOME / "clips"
CLIP_FRAMES = DEV_CLIPS / "frames.json"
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
#: The local mode's one series (`--local`, localscreen.py): this PC, x86 build.
LOCAL = localscreen.SERIES
LOCAL_SERIES = {LOCAL: ("x86_64", "this PC")}
#: The timing references' other encoder (fleet.REFERENCE_FAMILIES): the benchmark's x264.
X264 = {"x86_64": DATA / "anchors" / "x86_64-opt-bp4" / "bin" / "x264",
        "aarch64": DATA / "anchors" / "aarch64-graviton-opt-bp4" / "bin" / "x264"}
CAND_SUFFIX = "~cand"
#: A fast loop's expected wall and spend (nceval.launch): on warm pools a few minutes and the
#: boxes' share; a call that starts the pools adds their launch (~2 min) and, after the last
#: screen, their idle stop (12 boxes x 20 min x ~$0.07/h ~ $0.28).
EXPECTED_MINUTES = 8.0
EXPECTED_USD = 0.5
#: An adoption screen's: two stages of about 10 min each on warm pools; per arm its rung's
#: measured cost (`measured_arm_usd`), else about $0.006-0.011 a clip on both chips (the
#: reliability doc's 7.1), so up to ~$0.7 for 64 clips; plus the pools' idle stop.
SEQUENTIAL_MINUTES = 22.0
SEQUENTIAL_USD_PER_ARM = 0.7
#: The recent arms of a rung `measured_arm_usd` prices from.
MEASURED_ARMS = 8
#: A local adoption screen's expected wall per arm (validation, 2026-12-01: see
#: docs/PROCEDURES.md "Local screen"); the arms of one call share the two timing CPUs in turn.
LOCAL_MINUTES = 25.0
#: The instruction fast loop's expected wall: its encodes at native speed, eight at once (an
#: H.264 medium 720p 150-frame encode takes about 1 s), then the GPU scoring.
INSTRUCTION_FAST_LOOP_MINUTES = 5.0
#: A long-window arm's cost against a fast-loop arm's (one key share): it codes 7200 or 10800
#: frames a rung (12 clips at 600 or 900) where the DEV set codes 4050 (5 at 600, 7 at 150).
LONG_WINDOW_COST = 2.5
#: The run's CPU measure (`write_arm`): the instruction fast loop's.
CPU_INSTRUCTIONS = "instructions"
LOCAL_JUSTIFY = ("the sized sequential screen is the adoption rule; local mode costs no money "
                 "and times on the PC's two reserved cores")
SEQUENTIAL_JUSTIFY = ("the sized sequential screen is the adoption rule (owner, 2026-11-29; "
                      "screen-reliability-2026-11-29: 12 clips cannot tell typical effects "
                      "from noise)")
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
IMPROVES, DOES_NOT, NO_VERDICT = adoption.IMPROVES, adoption.DOES_NOT, adoption.NO_VERDICT
#: The fast loop's rankings: never an adoption verdict.
FAST_BETTER, FAST_WORSE = "FAST LOOP BETTER (ranking only)", "FAST LOOP WORSE (ranking only)"
FAST_BETTER_INSTR = "FAST LOOP BETTER (ranking only; CPU = instructions)"
FAST_WORSE_INSTR = "FAST LOOP WORSE (ranking only; CPU = instructions)"
#: The per-chip interval's statistics: the benchmark report's bootstrap (shown, not decisive).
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
    bad = [c["name"] for c in clips
           if {c["name"], c.get("source", c["name"]), c["family"]} & sealed]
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


def select_long(pool: list) -> list[dict]:
    """The long set (longwindow.py): per class (longwindow.LONG_COUNTS) grade A first, then
    the most frames, then the name; one clip per source family, none of the DEV set's (the
    two fast loops rank on different clips; the wide sets leave too few long clips); each with
    longwindow.LONGEST frames or more and the whole ladder."""
    taken_families = {c["family"] for c in dev_clips()}
    chosen = []
    for content_class, count in longwindow.LONG_COUNTS.items():
        members = sorted((c for c in pool if c.content_class == content_class
                          and c.frames >= longwindow.LONGEST and whole_ladder(c)
                          and c.name not in WIDE_EXCLUDED),
                         key=lambda c: (c.grade != "A", -c.frames, c.name))
        taken = 0
        for clip in members:
            if taken == count:
                break
            if clip.family in taken_families:
                continue
            chosen.append(clip_entry(clip, longwindow.LONGEST))
            taken_families.add(clip.family)
            taken += 1
        if taken < count:
            raise SystemExit(f"the dev pool has {taken} usable long {content_class} clips, "
                             f"not {count}")
    check_unsealed(chosen)
    return chosen


def write_long_set() -> None:
    clips = select_long(pool_clips())
    longwindow.LONG_SET.write_text(json.dumps({
        "name": "dev-long",
        "_comment": "The long-window fast loop's fixed set (tools/bench/devscreen.py "
                    "select-long, longwindow.py): from the dev pool, one clip per family, none "
                    "of the DEV set's families, never a sealed or held-out clip.",
        "clips": clips}, indent=1) + "\n")
    print(f"{len(clips)} clips -> {longwindow.LONG_SET}")


def dev_clips() -> list[dict]:
    return json.loads(DEV_SET.read_text())["clips"]


# --- the adoption draw ---------------------------------------------------------------------

def clip_entry(clip, frames: int) -> dict:
    """A pool clip as a screen's clip entry (the sets' fields), coded at `frames`."""
    return {"name": clip.name, "width": clip.width, "height": clip.height, "fps": clip.fps,
            "source_kbps": round(clip.source_kbps, 1), "content_class": clip.content_class,
            "frames_available": frames, "family": clip.family, "grade": clip.grade}


def class_quotas(available: dict[str, int], weights: dict[str, int], total: int) -> dict[str, int]:
    """Clips per class: `total` shared in proportion to `weights` by largest remainder; a
    class that would pass what it has `available` keeps all it has and the rest is shared
    again among the others."""
    if total > sum(available.values()):
        raise SystemExit(f"the dev pool has {sum(available.values())} usable families, "
                         f"not {total}")
    capped: dict[str, int] = {}
    while True:
        open_classes = [c for c in available if c not in capped]
        left = total - sum(capped.values())
        weight = sum(weights[c] for c in open_classes) or 1
        exact = {c: left * weights[c] / weight for c in open_classes}
        quotas = {c: int(exact[c]) for c in open_classes}
        by_remainder = sorted(open_classes, key=lambda c: (int(exact[c]) - exact[c], c))
        for c in by_remainder[:left - sum(quotas.values())]:
            quotas[c] += 1
        over = {c for c in open_classes if quotas[c] > available[c]}
        if not over:
            return {**capped, **quotas}
        capped.update({c: available[c] for c in over})


def draw(pool: list, seed: str, exclude_families: set[str] = frozenset(),
         stages: tuple[int, ...] = adoption.STAGES) -> list[list[dict]]:
    """The adoption screen's clips, one list per stage: one clip per source family (none of
    `exclude_families`), drawn by `seed`, classes in the pool's clip mix (each stage too), every
    ladder rung within the 50 % cap (`whole_ladder`), never sealed or held out; a clip of LONG
    frames or more is coded at the long window, unless its raw clip was made shorter before."""
    rng = random.Random(f"nanocodec-adoption-draw:{seed}")
    usable = [c for c in sorted(pool, key=lambda c: c.name) if whole_ladder(c)
              and c.name not in WIDE_EXCLUDED]
    weights: dict[str, int] = {}
    families: dict[str, dict[str, list]] = {}
    for clip in usable:
        weights[clip.content_class] = weights.get(clip.content_class, 0) + 1
        if clip.family not in exclude_families:
            families.setdefault(clip.content_class, {}).setdefault(clip.family, []).append(clip)
    available = {c: len(f) for c, f in families.items()}
    quotas = class_quotas(available, weights, sum(stages))
    picked: dict[str, list] = {}
    for content_class, by_family in sorted(families.items()):
        names = sorted(by_family)
        rng.shuffle(names)
        # a family's longest clip (the long window, where keys and rate control show)
        picked[content_class] = [max(by_family[f], key=lambda c: (c.frames, rng.random()))
                                 for f in names[:quotas[content_class]]]
    made = prepared_frames()
    out, taken = [], {c: 0 for c in picked}
    for size in stages:
        stage_quotas = class_quotas({c: len(v) - taken[c] for c, v in picked.items()},
                                    {c: len(v) for c, v in picked.items()}, size)
        stage = []
        for content_class, n in stage_quotas.items():
            for clip in picked[content_class][taken[content_class]:taken[content_class] + n]:
                # a clip shorter than the short window is left out of its stage, after the
                # draw so the other clips stay those drawn (2026-11-29: pool_tango_pristine
                # lists 147 frames; the boxes refuse a clip short of the window, V9)
                if clip.frames < SHORT:
                    continue
                frames = LONG if clip.frames >= LONG else SHORT
                stage.append(clip_entry(clip, made.get(clip.name, frames)))
            taken[content_class] += n
        check_unsealed(stage)
        out.append(stage)
    return out


def default_seed() -> str:
    """The day's draw (UTC): every screen of a day codes the same clips; tomorrow's differ."""
    return datetime.datetime.now(datetime.timezone.utc).date().isoformat()


def families_of(result_path: Path) -> set[str]:
    """Every source family an earlier screen's result coded (its arms' draws)."""
    result = json.loads(Path(result_path).read_text())
    found = {f for arm in result.get("arms", []) for f in arm.get("draw", {}).get("families", [])}
    if not found:
        raise SystemExit(f"{result_path}: no drawn families recorded (not an adoption screen)")
    return found


# --- raw clips -----------------------------------------------------------------------------

def prepared_frames() -> dict[str, int]:
    """{clip: frames} of the raw clips made (CLIP_FRAMES; a clip made before it existed takes
    its frames from the checked-in sets that made it)."""
    known: dict[str, int] = {}
    for path in sorted((REPO / "eval" / "clipset").glob("dev-*.json")):
        for entry in json.loads(path.read_text())["clips"]:
            known.setdefault(entry["name"], entry["frames_available"])
    if CLIP_FRAMES.exists():
        known.update(json.loads(CLIP_FRAMES.read_text()))
    return {name: frames for name, frames in known.items()
            if (DEV_CLIPS / f"{name}.yuv.zst").exists()}


def make_clips(entries: list[dict] | None = None) -> None:
    """Each clip's coded frames (default: the DEV set's) as raw I420, zstd-compressed, from
    the pool's own decode (nceval.clipframes, the pinned ffmpeg), once; kept (retention:
    devscreen) and listed with its frames in CLIP_FRAMES. A clip is one file whatever screen
    codes it, so a name keeps the frames it was first made with (`draw` reads them)."""
    from nceval.clipframes import decoder_environment, frames_command
    pooled = {c.name: c for c in pool_clips()}
    DEV_CLIPS.mkdir(parents=True, exist_ok=True)
    with open(DEV_CLIPS / ".lock", "a") as lock:  # screens started together make them once
        fcntl.flock(lock, fcntl.LOCK_EX)
        made = prepared_frames()
        for entry in entries if entries is not None else dev_clips():
            make_clip(entry, pooled, made, decoder_environment, frames_command)


def make_clip(entry: dict, pooled: dict, made: dict[str, int], decoder_environment,
              frames_command) -> None:
    """One raw clip (`make_clips`), recorded in `made` and CLIP_FRAMES."""
    target = DEV_CLIPS / f"{entry['name']}.yuv.zst"
    frames = entry["frames_available"]
    if target.exists():
        if made.get(entry["name"], frames) != frames:
            raise SystemExit(f"{entry['name']}: made at {made[entry['name']]} frames, "
                             f"not {frames}")
        return
    partial = target.with_suffix(".zst.part")
    # a long-window clip is its source's first frames under its own name (longwindow.py)
    decode = subprocess.Popen(frames_command(pooled[entry.get("source", entry["name"])], frames),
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
    made[entry["name"]] = frames
    CLIP_FRAMES.write_text(json.dumps(dict(sorted(made.items())), indent=0) + "\n")
    print(f"{target.name}: {frames} frames", flush=True)


# --- the plan ------------------------------------------------------------------------------

def with_params(argv: list[str], params: list[str]) -> list[str]:
    return [*argv, *(a for p in params for a in ("--param", p))]


def screen_jobs(codec: str, preset: str, params: list[str], base_params: list[str],
                clips: list[dict], key_period: int | None = None) -> list[dict]:
    """The base family's benchmark jobs and the candidate's twins, one unit per clip, in
    interleaved order (A B on the clip's first rung, B A on the next, ...). With `key_period`
    (a long-window arm) each clip is coded at that key share's window, a key every period."""
    base_family = f"nanocodec-{codec}@{preset}"
    keyint, long_frames = ((key_period, longwindow.share_of(key_period).window) if key_period
                           else (KEYINT, LONG))
    base_jobs = plan.plan(clips, [base_family], "cbr", list(plan.LADDER_720P30), SHORT, keyint,
                          long_frames=long_frames)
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
    #: A long-window arm's key share (frames per key, longwindow.py); None: the usual windows.
    key_period: int | None = None

    def clips(self, clips: list[dict]) -> list[dict]:
        """The arm's clips out of the call's: a long-window arm's share only."""
        if self.key_period is None:
            return clips
        window = longwindow.share_of(self.key_period).window
        return [c for c in clips if c["frames_available"] == window]

    @property
    def window(self) -> int | None:
        """The one window a long-window arm is judged on."""
        return longwindow.share_of(self.key_period).window if self.key_period else None

    @staticmethod
    def parse(spec: str, base_params: list[str], code_change: bool = False) -> "Arm":
        """`RUNG:name=value,name=value` (`--arm`), on top of the global `--base-param`; with
        `code_change` (`--base-commit`) `RUNG:` alone, the two builds at the same values."""
        preset, _, params = spec.partition(":")
        if not preset or not (params or code_change):
            raise SystemExit(f"--arm {spec!r}: give RUNG:name=value[,name=value...]")
        return Arm(preset, tuple(params.split(",")) if params else (), tuple(base_params))

    def sides(self, commit: str, base_commit: str | None) -> dict[str, dict]:
        """Exactly what each family runs: its build and its parameters (the candidate's are the
        base's plus the arm's; `screen_jobs`)."""
        return {"base": {"commit": base_commit or commit, "params": list(self.base_params)},
                "cand": {"commit": commit, "params": [*self.base_params, *self.params]}}


def describe_sides(sides: dict[str, dict]) -> str:
    """`base <commit>: <params>; cand <commit>: <params>`, `<none>` for no parameters."""
    return "; ".join(f"{side} {s['commit'][:12]}: {' '.join(s['params']) or '<none>'}"
                     for side, s in sides.items())


def sides_header(arms: list[Arm], commit: str, base_commit: str | None) -> list[str]:
    """A code change's run header: each arm's two sides, and a warning where an arm's
    parameters reach the candidate only (2026-12-02: `--arm RUNG:layers.count=2,...` meant for
    both sides screened forced against adaptive layering: -12 % CPU and +0.69 % dJ, not real)."""
    if not base_commit:
        return []
    lines = []
    for arm in arms:
        lines.append(f"{arm.preset}: {describe_sides(arm.sides(commit, base_commit))}")
        if arm.params:
            lines.append(f"  note: {' '.join(arm.params)} run on the candidate only; to force a "
                         "condition on both builds give it as --both-param NAME=V")
    return lines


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


def series_for(local: bool) -> dict[str, tuple[str, str]]:
    """The screen's series: the two chips' pools, or with `--local` this PC alone."""
    return LOCAL_SERIES if local else SERIES


def primary(runs: dict[str, Path]) -> Path:
    """The run whose jobs and arm stand for the screen's (c8i's, or the local run)."""
    return runs.get("c8i") or runs[LOCAL]


def run_name(codec: str, arm: Arm, commit: str, base_commit: str | None = None) -> str:
    digest = hashlib.sha256(json.dumps([commit, arm.params, arm.base_params, base_commit]
                                       if base_commit else [commit, arm.params, arm.base_params]
                                       ).encode()
                            ).hexdigest()[:8]
    stamp = datetime.datetime.now(datetime.timezone.utc).strftime("%Y%m%d-%H%M%S")
    share = f"-k{arm.key_period}" if arm.key_period else ""
    return f"{stamp}-{codec}-{arm.preset}-{digest}{share}"


def binaries(commit: str, series: dict[str, tuple[str, str]] = SERIES) -> dict[str, Path]:
    """{machine: the commit's release build} for `series`' machines
    (tools/dev/aws_cpu_ab.release_build: built once per commit and architecture on the build
    box, then kept in its BUILD_CACHE)."""
    machines = sorted({machine for machine, _ in series.values()})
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


#: The suffix of an adoption screen's stage-2 runs (stage 1's name plus this).
STAGE2_SUFFIX = "-s2"
#: `--stage1-only`'s verdict for a check whose stage-1 mean is within the allowance.
STAGE1_PASS = "STAGE 1 PASS"


def write_arm(run: Path, codec: str, arm: Arm, commit: str, base_commit: str | None,
              stage: dict | None = None, cpu: str | None = None) -> None:
    """The run's arm; for an adoption screen also its `stage`: {"stage": 1 or 2, "seed",
    "key_size", "unify", "families" (the whole draw's), "next" (stage 1: stage 2's clips)};
    for the instruction fast loop `cpu` CPU_INSTRUCTIONS."""
    (run / ARM_FILE).write_text(json.dumps({
        "codec": codec, "preset": arm.preset, "params": list(arm.params),
        "base_params": list(arm.base_params), "commit": commit, "base_commit": base_commit,
        **({"sequential": stage} if stage else {}), **({"cpu": cpu} if cpu else {}),
        **({"key_period": arm.key_period} if arm.key_period else {})},
        indent=1) + "\n")


def by_instructions(run: Path) -> bool:
    """Whether the run is an instruction fast loop's (its CPU from instruction counts)."""
    return (run / ARM_FILE).exists() and \
        json.loads((run / ARM_FILE).read_text()).get("cpu") == CPU_INSTRUCTIONS


def stage_of(runs: dict[str, Path]) -> dict | None:
    """An adoption screen's stage record (`write_arm`), or None for a fast loop."""
    run = runs.get("c8i") or runs.get(LOCAL)
    if run is None or not (run / ARM_FILE).exists():
        return None
    return json.loads((run / ARM_FILE).read_text()).get("sequential")


def run_clips(run: Path) -> list[str]:
    """The clips a run codes (its jobs' inputs)."""
    return sorted({j["input"] for j in json.loads((run / "jobs.json").read_text())})


def run_classes(run: Path) -> dict[str, str]:
    return {j["input"]: j.get("class", "") for j in json.loads((run / "jobs.json").read_text())}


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
        for series in (*SERIES, LOCAL):
            name = name.removesuffix(f"-{series}")
        return name
    # an adoption screen is taken up from its stage 1 (it finds or submits its stage 2)
    names = sorted({screen_name(r).removesuffix(STAGE2_SUFFIX) for r in a.runs})
    by_commit: dict[tuple, list] = {}
    for name in names:
        a.local = (RUNS / f"{name}-{LOCAL}").exists()
        runs = {s: RUNS / f"{name}-{s}" for s in series_for(a.local)}
        arm = read_arm(primary(runs))
        for series, run in runs.items():  # a pool that restarts codes them again
            if not a.local:
                devpool.adopt(series, run)
        a.codec = arm["codec"]
        by_commit.setdefault((arm["commit"], arm["base_commit"]), []).append(
            (Arm(arm["preset"], tuple(arm["params"]), tuple(arm["base_params"]),
                 arm.get("key_period")), runs))
    pool = pool_settings(a)
    series = series_for(a.local)
    results = []
    for (commit, base_commit), submitted in by_commit.items():
        commit = build_cache.canonical(commit)
        a.base_commit_canonical = build_cache.canonical(base_commit) if base_commit else None
        a.base_builds = binaries(a.base_commit_canonical, series) if base_commit else None
        print(f"resuming {len(submitted)} arm(s) of {commit[:12]}", flush=True)
        results += judge_all(a, submitted, commit, binaries(commit, series), pool)
    return {"status": "done", "stage": "devscreen", "codec": a.codec, "arms": results,
            "ladders": ladder_choices(results), **long_window_summary(results)}

# --- the price -----------------------------------------------------------------------------

def run_box_seconds(run: Path, series: str) -> float:
    """The box seconds a run's own jobs took (their records' wall times; the box records a
    routed run keeps also hold the box's references and canaries, shared with the other
    requests it coded, which devpool.JOB_WALL_OVERHEAD prices)."""
    try:
        ids = {j["id"] for j in json.loads((run / "jobs.json").read_text())}
    except (OSError, json.JSONDecodeError):
        return 0.0
    seconds = 0.0
    for path in (run / "series" / series).glob("box*/encodes.jsonl"):
        for line in path.read_text().splitlines():
            try:
                record = json.loads(line)
            except json.JSONDecodeError:
                continue
            if record.get("id") in ids:
                seconds += record.get("wall_s") or 0.0
    return seconds


def measured_arm_usd(codec: str, preset: str, runs: Path | None = None) -> float | None:
    """The median box cost of the rung's last MEASURED_ARMS arms (every stage and retry, both
    chips, at the pools' prices), None when none was measured. A rung's cost differs by over
    ten times along a ladder; a flat figure priced every one-arm screen at ~$1.20."""
    arms: dict[str, float] = {}
    for run in sorted((runs or RUNS).glob(f"*-{codec}-{preset}-*")):
        parts = run.name.split("-")  # <date>-<time>-<codec>-<preset>-<hash>[-s2][-retry]-<chip>
        if len(parts) < 6 or parts[2:4] != [codec, preset] or parts[-1] not in SERIES:
            continue
        arm = "-".join(parts[:5])
        arms[arm] = arms.get(arm, 0.0) + (run_box_seconds(run, parts[-1]) / 3600
                                          * devpool.JOB_WALL_OVERHEAD
                                          * devpool.BOX_USD_PER_HOUR[parts[-1]])
    costs = [usd for _, usd in sorted(arms.items())[-MEASURED_ARMS:] if usd > 0]
    return float(np.median(costs)) if costs else None


def screen_usd(codec: str, arms: list[Arm]) -> float:
    """An adoption screen's expected spend: each arm at its rung's measured cost (else
    SEQUENTIAL_USD_PER_ARM), plus the pools' idle stop."""
    per_arm = [measured_arm_usd(codec, arm.preset) for arm in arms]
    return sum(SEQUENTIAL_USD_PER_ARM if usd is None else usd for usd in per_arm) + EXPECTED_USD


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


def pool_settings(a) -> dict:
    """Where the screen's encodes run: the warm pools' options, or the local mode's."""
    if a.local:
        return {"local": True, "cpus": tuple(int(c) for c in a.timing_cpus.split(",")),
                "workers": a.instruction_workers}  # None: each mode's default
    return {"boxes": a.pool_boxes, "idle_minutes": a.idle_minutes}


def measure_local(run: Path, decoder: Path, pool: dict) -> dict[str, str]:
    """The local mode's one run (localscreen.py): its clips staged, its encodes timed on the
    timing cores while the matched subset's instructions are counted on the general cores,
    then scored on this PC's GPU as the chips' runs are. {step: failure}."""
    failures: dict[str, str] = {}
    log = run / "devscreen.log"
    localscreen.sweep()  # what killed screens left (their leases went with them)
    if by_instructions(run):  # no timed encode, no timing lock (localscreen `fastloop`)
        workers = pool["workers"] or localscreen.FAST_LOOP_WORKERS
        if run_step(localscreen.fastloop_command(run, workers), log):
            failures[LOCAL] = f"the instruction fast loop failed ({log})"
        elif run_step(score_command(run, LOCAL), log, score_env(decoder)):
            failures[LOCAL] = f"{SCORING_FAILED} ({log})"
        return failures
    workers = pool["workers"] or localscreen.INSTRUCTION_WORKERS
    counted: list[int] = []
    counting = threading.Thread(target=lambda: counted.append(run_step(
        localscreen.instructions_command(run, workers, localscreen.SUBSET_CLIPS), log)))
    counting.start()
    with localscreen.ClipStager(run) as stager:
        status = run_step(localscreen.encode_command(run, pool["cpus"]), log)
    if status or stager.failure:
        failures[LOCAL] = f"the local encodes failed: {stager.failure or f'exit {status}'} ({log})"
    elif run_step(score_command(run, LOCAL), log, score_env(decoder)):
        failures[LOCAL] = f"{SCORING_FAILED} ({log})"
    counting.join()
    if counted != [0]:
        failures[f"{LOCAL} instructions"] = f"the instruction counts failed ({log})"
    return failures


def measure(runs: dict[str, Path], decoder: Path, pool: dict) -> dict[str, str]:
    """One screen's two chips: each routed by its pool, then scored, c8i first (the c8g pass
    then copies its scores by stream SHA-256). {series: failure} for steps that failed. The
    local mode's one run: `measure_local`."""
    if pool.get("local"):
        return measure_local(runs[LOCAL], decoder, pool) if LOCAL in runs else {}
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
                failures[series] = f"{SCORING_FAILED} ({log})"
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

#: The most of a draw that may leave the view (`clip_quality`: a base curve refused, or curves
#: whose quality ranges do not touch) before the screen gives NO VERDICT: beyond it the judged
#: clips no longer stand for the draw's classes.
MAX_OUT_OF_VIEW_FRACTION = 0.10
#: `verdict`'s `missing` key for a failure of the whole draw (not of one chip): never retried.
DRAW = "draw"

#: Why a window left the view (`clip_quality`), as the result JSON's `out_of_view.kinds` names
#: it: the base's own curve refused, or curves whose quality ranges do not touch on a metric
#: with the candidate's wholly above or wholly below the base's.
BASE_REFUSED, CANDIDATE_ABOVE, CANDIDATE_BELOW = "base refused", "candidate above", "candidate below"
#: A clip whose windows or metrics left the view for more than one of those reasons.
MIXED = "mixed"
#: `describe`'s words for each kind, so a human sees which way a dropped clip went.
KIND_LABELS = {
    BASE_REFUSED: "the base's own curve breaks the rules",
    CANDIDATE_ABOVE: "CANDIDATE BETTER EVERYWHERE (its quality range lies wholly above the "
                     "base's; see the rates)",
    CANDIDATE_BELOW: "CANDIDATE WORSE EVERYWHERE (its quality range lies wholly below the "
                     "base's; see the rates)",
    MIXED: "MIXED (more than one reason; see each)"}
DIRECTION_KIND = {bdj.TEST_ABOVE: CANDIDATE_ABOVE, bdj.TEST_BELOW: CANDIDATE_BELOW}


def clip_quality(points: dict[str, dict], base: str, cand: str,
                 judged_window: int | None = None
                 ) -> tuple[dict[str, float | str], dict[str, dict[str, dict]]]:
    """({clip: the candidate's BD-J log rate ratio against the base (the mean over its windows;
    with `judged_window`, that window's alone), or why it has none},
    {clip: {window: {"kind": why it left, "metrics": {metric: why}}}} for the windows out of
    view).

    The base is the anchor, so the benchmark's V14 rule applies (nceval.bdj.anchor_refusals): a
    window whose BASE curve breaks the rules on any metric leaves the view for both arms, and
    a clip all of whose windows left it is not judged (never counted as missing: the base's
    own curve says nothing about the candidate, and coding it again would not change it).
    So does a window where the two whole curves' quality ranges do not touch on a metric
    (bdj.DisjointRanges): the report's family loses such a clip and it leaves the common set,
    the only set two arms share; never extrapolated. Its kind says which way
    (CANDIDATE_ABOVE / CANDIDATE_BELOW), with the arms' rates in the reason."""
    test, _ = report.curves(report.with_windows(points))
    per_window: dict[str, list[float]] = {}
    out: dict[str, float | str] = {}
    out_of_view: dict[str, dict[str, dict]] = {}
    for window in sorted(set(test.get(base, {})) | set(test.get(cand, {}))):
        if judged_window and not window.endswith(f"{report.WINDOW_SEP}{judged_window}"):
            continue
        clip = report.base_clip(window)
        b, c = test.get(base, {}).get(window, []), test.get(cand, {}).get(window, [])
        whole = complete(b, c) and complete(c, b)
        refusals = bdj.anchor_refusals(report.bdj_curve(b), report.ENVELOPE, "base") \
            if whole else {}
        if refusals:
            out_of_view.setdefault(clip, {})[window] = {"kind": BASE_REFUSED,
                                                        "metrics": refusals}
            continue
        try:
            if len(b) < bdj.MIN_POINTS or len(c) < bdj.MIN_POINTS:
                raise report.CurveRefusal(f"{window}: {len(b)} base and {len(c)} candidate points")
            bds, disjoint = [], {}
            for metric in bdj.METRICS:
                try:
                    bds.append(report.clip_bd(c, b, metric).bd_rate_percent)
                except report.NoOverlap as why:
                    if not whole:  # a failed encode or score: missing, retried
                        raise
                    disjoint[metric] = why
        except report.CurveRefusal as why:
            out[clip] = str(why)
            continue
        if disjoint:
            out_of_view.setdefault(clip, {})[window] = no_overlap(disjoint, b, c)
            continue
        per_window.setdefault(clip, []).append(math.log1p(float(np.mean(bds)) / 100))
    for clip, logs in per_window.items():
        out.setdefault(clip, float(np.mean(logs)))
    return out, {c: w for c, w in out_of_view.items() if c not in out}


def no_overlap(disjoint: dict[str, "report.NoOverlap"], base: list[dict],
               cand: list[dict]) -> dict:
    """A window's out-of-view entry for the metrics whose ranges do not touch: its kind (the
    candidate above or below the base, MIXED when the metrics disagree) and each metric's
    reason with the arms' mean coded rates, so "better everywhere" can be checked against the
    bits it took."""
    kinds = {DIRECTION_KIND.get(why.direction, MIXED) for why in disjoint.values()}
    rates = [float(np.mean([rate for rate, _ in report.bdj_curve(arm)])) for arm in (cand, base)]
    detail = (f"candidate {rates[0]:.0f} kbps against the base's {rates[1]:.0f} "
              f"({100 * (rates[0] / rates[1] - 1):+.1f} %), mean over the ladder")
    return {"kind": kinds.pop() if len(kinds) == 1 else MIXED,
            "metrics": {metric: f"{why}; {detail}" for metric, why in disjoint.items()}}


def complete(base: list[dict], cand: list[dict]) -> bool:
    """Whether the `base` arm's curve on a window is whole: every rung the other arm (`cand`)
    coded, every metric scored. Only whole curves take a window out of view; a short one is a
    failed encode or score, missing (and retried) as before."""
    curve = report.bdj_curve(base)
    return len(base) >= max(bdj.MIN_POINTS, len(cand)) and all(
        v is not None for _, values in curve for v in values.values())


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
            planned_clips: list[str], series: tuple[str, ...] = tuple(SERIES),
            instructions: dict[str, dict[str, float | str]] | None = None,
            window: int | None = None) -> dict:
    """Each chip's figures over the planned clips (module doc), or what is missing (NO
    VERDICT), with the fast loop's ranking: FAST_BETTER when the score is below 0 on both
    chips. An adoption screen decides on these chips with `nceval.adoption` instead.
    `series_points`: {series: {job id: point}} from the benchmark report's loader; every
    one of `series` (the chips, or the local mode's) must be there. `instructions`: the
    instruction fast loop's CPU term ({series: localscreen.instruction_cpu}) in place of the
    encodes' times, ranked FAST_BETTER_INSTR / FAST_WORSE_INSTR. `window`: a long-window arm's
    one judged window."""
    chips, missing, qualities, out_of_view = {}, {}, {}, {}
    for name in series:
        points = series_points.get(name)
        if not points:
            missing[name] = {"all": "no timed and scored points"}
            continue
        qualities[name], dropped = clip_quality(points, base, cand, window)
        for clip, windows in dropped.items():
            out_of_view.setdefault(clip, {}).update(windows)
    # a clip out of view on one chip is out on every chip, so they score the same clips
    judged = [c for c in planned_clips if c not in out_of_view]
    view = out_of_view_record(out_of_view, planned_clips)
    if view["fraction"] > MAX_OUT_OF_VIEW_FRACTION:
        missing[DRAW] = {"out of view": view["reason"]}
    # a dropped loser would raise the candidate's mean: never a verdict, always a look
    for clip in view["worse"]:
        missing.setdefault(DRAW, {})[clip] = worse_reason(clip)
    for name, quality in qualities.items():
        cpu = instructions[name] if instructions else clip_cpu(series_points[name], base, cand)
        lacking = {}
        for clip in judged:
            q, t = quality.get(clip, "no quality"), cpu.get(clip, "no CPU")
            if isinstance(q, str) or isinstance(t, str):
                lacking[clip] = "; ".join(x for x in (q, t) if isinstance(x, str))
        if lacking:
            missing[name] = lacking
            continue
        if judged:
            chips[name] = chip_score(quality, cpu, judged, k)
    better, worse = (FAST_BETTER_INSTR, FAST_WORSE_INSTR) if instructions else \
        (FAST_BETTER, FAST_WORSE)
    if missing:
        decision = NO_VERDICT
    elif all(c["score"] < 0 for c in chips.values()):
        decision = better
    else:
        decision = worse
    out = {"verdict": decision, "k": k, "chips": chips, "missing": missing,
           "out_of_view": view,
           "look": [{"clip": c, "reason": worse_reason(c)} for c in view["worse"]]}
    if instructions:
        out["cpu_measure"] = CPU_INSTRUCTIONS
    return out


#: The window kinds that drop a clip on which the candidate is worse somewhere (`verdict`):
#: such a drop would raise the candidate's mean, so it gives NO VERDICT and a LOOK, never an
#: adoption. A CANDIDATE_ABOVE drop stays: it can only lower the candidate's mean.
WORSE_KINDS = (CANDIDATE_BELOW, MIXED)


def worse_reason(clip: str) -> str:
    return f"candidate worse everywhere on {clip}: look"


def out_of_view_record(out_of_view: dict[str, dict[str, dict]],
                       planned_clips: list[str]) -> dict:
    """The result JSON's record of the clips out of view (`clip_quality`): how many clips and
    clip-metrics, each clip's kind (which way a non-overlap went) and every reason, the clips
    of each kind, the fraction of the draw, and the clips with a window of WORSE_KINDS
    (`worse`)."""
    clips = sorted(c for c in out_of_view if c in planned_clips)
    metrics: dict[str, int] = {}
    kinds: dict[str, str] = {}
    for clip in clips:
        windows = out_of_view[clip].values()
        for entry in windows:
            for metric in entry["metrics"]:
                metrics[metric] = metrics.get(metric, 0) + 1
        found = {entry["kind"] for entry in windows}
        kinds[clip] = found.pop() if len(found) == 1 else MIXED
    by_kind = {kind: sum(k == kind for k in kinds.values()) for kind in sorted(set(kinds.values()))}
    fraction = len(clips) / len(planned_clips) if planned_clips else 0.0
    counts = ", ".join(f"{n} {kind}" for kind, n in by_kind.items()) or "none"
    reason = (f"{len(clips)} of {len(planned_clips)} clips out of view ({100 * fraction:.0f} %, "
              f"limit {100 * MAX_OUT_OF_VIEW_FRACTION:.0f} %): {counts}")
    return {"clips": len(clips), "planned": len(planned_clips), "fraction": fraction,
            "limit": MAX_OUT_OF_VIEW_FRACTION, "clip_metrics": metrics, "kinds": kinds,
            "by_kind": by_kind, "reason": reason,
            "worse": [c for c in clips
                      if any(e["kind"] in WORSE_KINDS for e in out_of_view[c].values())],
            "why": {c: {window: entry["metrics"] for window, entry in out_of_view[c].items()}
                    for c in clips}}


def instruction_terms(runs: dict[str, Path], points: dict[str, dict]) -> dict | None:
    """The instruction fast loop's CPU term for `verdict`, or None for a timed run."""
    run = runs.get(LOCAL)
    if run is None or not by_instructions(run):
        return None
    return {LOCAL: localscreen.instruction_cpu(run, points.get(LOCAL, {}))}


def load_points(run: Path) -> dict[str, dict]:
    """{job id: point} of the run's one series, through the benchmark report's checks (V23,
    the references and canaries, V7); empty when the report refuses the series."""
    jobs = {j["id"]: j for j in json.loads((run / "jobs.json").read_text())}
    # a local run has no timing references or canaries: its times are checked per encode (V7,
    # V8 by box.encode_job) and an encode refused twice is marked `untimed` (localscreen.py)
    local = (run / "series" / LOCAL).is_dir()
    try:
        return next(iter(report.load_series(run, jobs, check_speed=not local,
                                            divergence=report.DEV_REFERENCE_DIVERGENCE
                                            ).values()), {})
    except report.ReportRefusal as why:
        print(f"{run.name}: refused by the report's checks: {why}", flush=True)
        return {}


def describe(result: dict) -> str:
    sequential = result.get("decision")
    rule = ("adoption rule: the 95 % upper bound of the chip-averaged score below the "
            "allowance, each chip's mean too" if "draw" in result else
            "fast loop: ranking only, never an adoption")
    instructions = result.get("cpu_measure") == CPU_INSTRUCTIONS
    if instructions:
        rule += ("; CPU = instructions (perf, user space) of every encode, not time: "
                 "never an adoption verdict")
    lines = [f"{result['codec']}@{result['preset']} {' '.join(result['params'])}"
             + (f" on {' '.join(result['base_params'])}" if result["base_params"] else "")
             + (f" [{longwindow.label(result['key_period'])}]" if result.get("key_period")
                else "")
             + f": {result['verdict']} (k = {result['k']:.3f}; score = dJ + k dCPU; {rule})"]
    if result.get("base_commit") and result.get("sides"):
        lines.append(f"  sides: {describe_sides(result['sides'])}")
    if sequential:
        lines.append(f"  {sequential['clips']} clips: mean {sequential['mean']:+.2f}, upper "
                     f"bound {sequential['upper']:+.2f}; {sequential['reason']}")
        for flag in sequential["flags"]:
            lines.append(f"  LOOK: {flag['clip']} ({flag['class']}) dJ {flag['dj_pct']:+.1f} % "
                         f"(worse than +{adoption.WORST_CLIP_DJ_PCT:g} % on one clip)")
    for look in result.get("look", []):
        lines.append(f"  LOOK: {look['reason']} (dropped from the view: NO VERDICT)")
    if result.get("local_cpu"):
        lines.append(f"  local CPU check: {result['local_cpu']['reason']}")
    for series, chip in result["chips"].items():
        cpu = "dCPU (instructions)" if instructions else "dCPU"
        lines.append(f"  {series}: dJ {chip['dj_pct']:+.2f}%  {cpu} {chip['dcpu_pct']:+.2f}%  "
                     f"score {chip['score']:+.2f} [{chip['score_low']:+.2f}, "
                     f"{chip['score_high']:+.2f}] over {chip['clips']} clips")
    for series, lacking in result["missing"].items():
        for clip, why in lacking.items():
            lines.append(f"  {series} {clip}: missing ({why})")
    view = result.get("out_of_view")
    if view and view["clips"]:
        lines.append(f"  out of view, dropped for both arms: {view['reason']}; clip-metrics "
                     f"{view['clip_metrics']}")
        for clip, windows in view["why"].items():
            kind = view.get("kinds", {}).get(clip, BASE_REFUSED)
            lines.append(f"    DROPPED {clip}: {KIND_LABELS.get(kind, kind)}")
            for name, refusals in windows.items():
                lines.append(f"      {name}: {'; '.join(refusals.values())}")
    if result.get("key_report"):
        lines.append(longwindow.describe_key_report(result["key_report"]))
    return "\n".join(lines)


#: The suffix of a screen's one re-request of the clips a chip lacks (`retry_missing`).
RETRY_SUFFIX = "-retry"
#: A chip's failure when its scoring pass failed (after localscore's own re-scoring of a
#: killed pass): its streams are coded and kept, so nothing is re-encoded or pruned for it,
#: and a resumed screen (`devscreen.py judge`) scores them again.
SCORING_FAILED = "scoring failed"


def rescorable(failures: dict[str, str]) -> set[str]:
    """The chips whose streams are coded but not scored (a failed scoring pass)."""
    return {s for s, why in failures.items() if why.startswith(SCORING_FAILED)}


def retry_missing(runs: dict[str, Path], missing: dict[str, dict], decoder: Path,
                  pool: dict) -> tuple[dict[str, dict], dict[str, str]]:
    """Code once more, for both arms, the clips a chip lacks quality or CPU for (owner,
    2026-11-29: never score over fewer clips, which drops a content class), and give each
    chip's points with those clips' points replaced by the retry's: ({series: points},
    {series: failure}). A whole-chip miss ("all") is not retried here. The local mode codes
    its own run again: its encoder takes up only the jobs without a timed encode."""
    if pool.get("local"):
        failures = measure(runs, decoder, pool)
        return {s: load_points(r) for s, r in runs.items()}, failures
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
            # scored streams are not kept; unscored ones stay for a resumed screen
            if devpool.done(retry_runs[series], series) and series not in rescorable(failures):
                fleet.prune(retry_runs[series], series, modes=("cbr",))
        points[series] = own
    return points, failures


def gather(a, arm: Arm, runs: dict[str, Path], builds: dict[str, Path], pool: dict,
           k: float) -> tuple[dict[str, dict], dict[str, str], bool]:
    """One stage of an arm, once its jobs are submitted: routed, scored, its streams pruned,
    as ({series: points}, {step: failure}, retried). A chip lacking some clips re-requests
    them once (`retry_missing`) before they count as missing."""
    failures = measure(runs, builds["x86_64"], pool)
    base = f"nanocodec-{a.codec}@{arm.preset}"
    points = {s: load_points(r) for s, r in runs.items()}
    first = verdict(points, base, base + CAND_SUFFIX, k, run_clips(primary(runs)), tuple(runs),
                    instruction_terms(runs, points), arm.window)
    # a chip whose scoring failed lacks scores, not encodes: never coded again (2026-11-29: a
    # killed scoring pass re-encoded all 368 jobs of a chip), and its streams stay to be scored
    unscored = rescorable(failures)
    lacking = {s: why for s, why in first["missing"].items() if s in runs and s not in unscored}
    if lacking:
        points, retry_failures = retry_missing(runs, lacking, builds["x86_64"], pool)
        failures.update({f"{s} retry": why for s, why in retry_failures.items()})
    for series, run in runs.items():  # a scored stream is not kept (the bench entry's rule)
        if devpool.done(run, series) and series not in unscored:  # unrouted: no streams yet
            fleet.prune(run, series, modes=("cbr",))
    return points, failures, bool(first["missing"])


def arm_result(a, arm: Arm, commit: str, runs: dict[str, Path], judged: dict, k: float,
               k_source: str, failures: dict, started: float) -> dict:
    judged.update({"status": "done", "stage": "devscreen", "codec": a.codec,
                   "preset": arm.preset, "params": list(arm.params),
                   "base_params": list(arm.base_params), "commit": commit,
                   "base_commit": a.base_commit_canonical,
                   "sides": arm.sides(commit, a.base_commit_canonical), "k_source": k_source,
                   "runs": {s: str(r) for s, r in runs.items()}, "failures": failures,
                   "wall_seconds": round(time.monotonic() - started)})
    print(describe(judged), flush=True)
    return judged


def judge(a, arm: Arm, commit: str, runs: dict[str, Path], builds: dict[str, Path],
          pool: dict) -> dict:
    """A fast loop's arm: one stage on the fixed set, ranked (`verdict`)."""
    started = time.monotonic()
    k, k_source = front_k.resolve(a.codec, arm.preset, a.k)
    points, failures, retried = gather(a, arm, runs, builds, pool, k)
    base = f"nanocodec-{a.codec}@{arm.preset}"
    instructions = instruction_terms(runs, points)
    result = verdict(points, base, base + CAND_SUFFIX, k, run_clips(primary(runs)), tuple(runs),
                     instructions, arm.window)
    result["retried"] = retried
    if arm.key_period:  # longwindow.py: the share's key figures, from the same points
        series = "c8i" if "c8i" in runs else LOCAL  # the primary run's (`primary`)
        result["key_period"] = arm.key_period
        result["key_report"] = longwindow.key_report(primary(runs), series, base,
                                                     base + CAND_SUFFIX, arm.key_period)
    if LOCAL in runs and not instructions:  # the instruction fast loop has no times to check
        local_check(result, [runs[LOCAL]], points)
    return arm_result(a, arm, commit, runs, result, k, k_source, failures, started)


def stage2_runs(a, arm: Arm, commit: str, runs: dict[str, Path], stage: dict,
                builds: dict[str, Path]) -> dict[str, Path]:
    """Stage 2 of an adoption screen: its runs if submitted before (a resumed screen), else
    submitted now on the draw's remaining clips."""
    first = primary(runs)
    name = first.name.removesuffix("-" + first.name.rsplit("-", 1)[1]) + STAGE2_SUFFIX
    existing = {s: RUNS / f"{name}-{s}" for s in runs}
    if all(r.exists() for r in existing.values()):
        for series, run in existing.items():
            if series != LOCAL:
                devpool.adopt(series, run)
        return existing
    clips = stage["next"]
    make_clips(clips)
    jobs = screen_jobs(a.codec, arm.preset, list(arm.params), list(arm.base_params), clips)
    print(f"dev screen {name}: stage 2, {len(jobs)} encodes per chip over {len(clips)} clips",
          flush=True)
    return submit_arm(a, arm, commit, name, jobs, builds, {**stage, "stage": 2, "next": []},
                      sorted(DEV_CLIPS / f"{c['name']}.yuv.zst" for c in clips))


def judge_sequential(a, arm: Arm, commit: str, runs: dict[str, Path],
                     builds: dict[str, Path], pool: dict) -> dict:
    """An adoption screen's arm (`nceval.adoption`): stage 1, its futility check, then stage 2
    and the decision over every clip of both."""
    started = time.monotonic()
    stage = stage_of(runs)
    allowance = adoption.allowance_for(stage)
    k, k_source = front_k.resolve(a.codec, arm.preset, a.k)
    base = f"nanocodec-{a.codec}@{arm.preset}"
    points, failures, retried = gather(a, arm, runs, builds, pool, k)
    planned, classes = run_clips(primary(runs)), run_classes(primary(runs))
    series = tuple(runs)
    judged = verdict(points, base, base + CAND_SUFFIX, k, planned, series)
    stages = {"1": {s: str(r) for s, r in runs.items()}}
    decision = None
    if not judged["missing"]:
        decision = adoption.decide(judged["chips"], k, final=False, allowance=allowance,
                                   classes=classes)
        print(f"{arm.preset} {' '.join(arm.params)}: stage 1, {decision.reason}", flush=True)
    if decision is not None and decision.continues and getattr(a, "stage1_only", False):
        judged["verdict"] = STAGE1_PASS
        judged.update({"decision": decision.as_dict(), "retried": retried, "stages": stages,
                       "draw": {"seed": stage["seed"], "families": stage["families"],
                                "clips": sorted(planned)}})
        if LOCAL in runs:
            local_check(judged, [runs[LOCAL]], points)
        return arm_result(a, arm, commit, runs, judged, k, k_source, failures, started)
    if decision is not None and decision.continues:
        later = stage2_runs(a, arm, commit, runs, stage, builds)
        stages["2"] = {s: str(r) for s, r in later.items()}
        more, more_failures, more_retried = gather(a, arm, later, builds, pool, k)
        failures.update({f"stage 2 {s}": why for s, why in more_failures.items()})
        retried |= more_retried
        planned += run_clips(primary(later))
        classes.update(run_classes(primary(later)))
        points = {s: {**points.get(s, {}), **more.get(s, {})} for s in series}
        judged = verdict(points, base, base + CAND_SUFFIX, k, sorted(planned), series)
        decision = None if judged["missing"] else adoption.decide(
            judged["chips"], k, final=True, allowance=allowance, classes=classes)
    judged["verdict"] = decision.verdict if decision is not None else NO_VERDICT
    judged.update({"decision": decision.as_dict() if decision is not None else None,
                   "retried": retried, "stages": stages,
                   "draw": {"seed": stage["seed"], "families": stage["families"],
                            "clips": sorted(planned)}})
    if LOCAL in runs:
        local_check(judged, [Path(r[LOCAL]) for r in stages.values()], points)
    return arm_result(a, arm, commit, runs, judged, k, k_source, failures, started)


def local_check(judged: dict, runs: list[Path], points: dict[str, dict]) -> None:
    """The local mode's CPU check (localscreen.cpu_check) on the arm's stages, recorded as
    `local_cpu`; when the instruction counts and the times disagree (or are missing) the
    verdict is localscreen.PAID_REQUIRED: the paid both-chip screen decides."""
    if judged["verdict"] == NO_VERDICT:
        return
    check = localscreen.cpu_check(runs, points.get(LOCAL, {}))
    judged["local_cpu"] = check
    if not check["agrees"]:
        judged["verdict"] = localscreen.PAID_REQUIRED


def record(a, result: dict) -> None:
    """With --record, the arm's ledger row as soon as it is judged (nceval.quick's rows): a
    call that is killed or still waiting on other arms has recorded what it judged
    (2026-11-29: rows written only at a call's end were missing for hours)."""
    if getattr(a, "record", False):
        from nceval import quick
        levers.record(quick.ledger_rows({"arms": [result]}, str(a.json)), "nceval.quick")


def judge_all(a, submitted: list[tuple[Arm, dict[str, Path]]], commit: str,
              builds: dict[str, Path], pool: dict) -> list[dict]:
    """Every arm judged in its own thread (an adoption screen's stages in turn: `stage_of`);
    an arm whose judgement raises is NO VERDICT with the reason, and the other arms go on
    (2026-11-28: one timeout crashed a 12-arm call)."""
    results: list[dict | None] = [None] * len(submitted)

    def one(index: int) -> None:
        arm, runs = submitted[index]
        try:
            how = judge_sequential if stage_of(runs) else judge
            results[index] = how(a, arm, commit, runs, builds, pool)
            record(a, results[index])
        except (Exception, SystemExit) as why:  # noqa: BLE001 (reported in the result)
            print(f"{arm.preset} {' '.join(arm.params)}: judgement failed: {why!r}", flush=True)
            results[index] = {"status": "failed", "verdict": NO_VERDICT, "codec": a.codec,
                              "preset": arm.preset, "params": list(arm.params),
                              "base_params": list(arm.base_params), "commit": commit,
                              "base_commit": a.base_commit_canonical,
                              "sides": arm.sides(commit, a.base_commit_canonical), "chips": {},
                              "missing": {"all": repr(why)},
                              "runs": {s: str(r) for s, r in runs.items()}}
    threads = [threading.Thread(target=one, args=(i,)) for i in range(len(submitted))]
    for t in threads:
        t.start()
    for t in threads:
        t.join()
    return [r for r in results if r is not None]


def submit_arm(a, arm: Arm, commit: str, name: str, jobs: list[dict], builds: dict[str, Path],
               stage: dict | None, clip_files: list[Path]) -> dict[str, Path]:
    """One arm's runs on both chips, written and (unless --dry-run) submitted to the pools,
    their clips added to the pools' stage."""
    runs = {}
    for series, (machine, _) in series_for(a.local).items():
        base = (a.base_commit_canonical, a.base_builds[machine]) if a.base_builds else None
        chip = chip_jobs(jobs, name, commit, builds[machine], base)
        runs[series] = make_run(name, series, chip)
        write_arm(runs[series], a.codec, arm, commit, a.base_commit_canonical, stage,
                  CPU_INSTRUCTIONS if getattr(a, "instruction_fast_loop", False) else None)
        if not a.dry_run and series != LOCAL:  # the local run is coded by `measure_local`
            devpool.stage(series, builds[machine], X264[machine], clip_files)
            devpool.submit(series, runs[series], chip)
    return runs


def screen_clips(a) -> tuple[list[dict], dict | None]:
    """The call's first clips and, for an adoption screen, the stage record its arms share
    (`write_arm`): the draw's stage 1 and the rest for stage 2; the fast loop's DEV set."""
    if a.fast_loop:
        return (longwindow.all_share_clips() if a.long_window else dev_clips()), None
    if a.long_window:
        raise SystemExit("--long-window is a fast loop's option (ranking only): give --fast-loop")
    if os.environ.get("NC_DEV_SET"):
        raise SystemExit("NC_DEV_SET names a fixed set: that is the fast loop (--fast-loop, "
                         "ranking only); adoption codes the day's draw of the dev pool")
    exclude = set().union(*(families_of(p) for p in a.disjoint_from)) if a.disjoint_from \
        else set()
    seed = a.draw or default_seed()
    first, rest = draw(pool_clips(), seed, exclude)
    print(f"draw {seed!r}: {len(first)} + {len(rest)} clips, one per family"
          + (f", none of {len(exclude)} families coded before" if exclude else ""), flush=True)
    return first, {"stage": 1, "seed": seed, "key_size": a.key_size, "unify": a.unify,
                   "families": sorted(c["family"] for c in first + rest), "next": rest}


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
    for line in sides_header(arms, commit, a.base_commit_canonical):
        print(line, flush=True)
    if a.long_window:  # each arm once per key share (longwindow.py)
        arms = [dataclasses.replace(arm, key_period=share.period) for arm in arms
                for share in longwindow.SHARES]
    for arm in arms:  # before any box or build: a rung without a front slope is refused
        front_k.resolve(a.codec, arm.preset, a.k)
    a.instruction_fast_loop = instruction_fast_loop(a)
    if a.instruction_fast_loop:
        a.local = True  # this PC's general cores: no box, no spend
    clips, stage = screen_clips(a)
    planned = {arm: screen_jobs(a.codec, arm.preset, list(arm.params), list(arm.base_params),
                                arm.clips(clips), arm.key_period) for arm in arms}
    encodes = sum(len(j) for j in planned.values())
    long_cost = LONG_WINDOW_COST if a.long_window else 1.0
    sizing = f"at most {a.pool_boxes}" if a.pool_boxes else "auto-sized"
    series = series_for(a.local)
    if a.instruction_fast_loop:
        launch.gate(f"local fast loop {a.codec} (CPU = instructions, ranking only): "
                    f"{len(arms)} arm(s), {encodes} untimed encodes of {len(clips)} clips, "
                    f"each counted by perf, on up to "
                    f"{a.instruction_workers or localscreen.FAST_LOOP_WORKERS} general cores "
                    f"(never the timing cores), scored on this PC's GPU",
                    INSTRUCTION_FAST_LOOP_MINUTES * len(arms) * long_cost, 0.0, a.justify)
    elif a.local:
        launch.gate(f"local {'adoption screen' if stage else 'fast loop'} {a.codec}: "
                    f"{len(arms)} arm(s), {encodes} encodes in stage 1 of {len(clips)} clips"
                    + (f", up to {len(stage['next'])} more clips each in stage 2" if stage else "")
                    + f", timed on this PC's CPUs {a.timing_cpus}, scored on its GPU",
                    LOCAL_MINUTES * len(arms) if stage else EXPECTED_MINUTES * long_cost, 0.0,
                    a.justify or (LOCAL_JUSTIFY if stage else None))
    elif stage:
        launch.gate(f"adoption screen {a.codec}: {len(arms)} arm(s), {encodes} encodes per "
                    f"chip in stage 1 of {len(clips)} clips, up to {len(stage['next'])} more "
                    f"clips each in stage 2, on the warm pools ({sizing} boxes)",
                    SEQUENTIAL_MINUTES, screen_usd(a.codec, arms),
                    a.justify or SEQUENTIAL_JUSTIFY)
    else:
        launch.gate(f"fast loop {a.codec}: {len(arms)} arm(s), {encodes} encodes per chip on "
                    f"the warm pools ({sizing} boxes)", EXPECTED_MINUTES * long_cost,
                    EXPECTED_USD * long_cost,
                    a.justify)
    make_clips(clips)
    builds = binaries(commit, series)
    a.base_builds = (binaries(a.base_commit_canonical, series) if a.base_commit_canonical
                     else None)
    # before any box (2026-11-28: an unknown parameter was refused only on the box)
    for arm in arms:
        for side in (builds, a.base_builds or builds):
            checkrun.check_known(side["x86_64"], a.codec,
                                 levers.pairs_to_dict([*arm.base_params, *arm.params]))
    RUNS.mkdir(parents=True, exist_ok=True)
    pool = pool_settings(a)
    clip_files = sorted(DEV_CLIPS / f"{c['name']}.yuv.zst" for c in clips)
    submitted = []
    for arm, jobs in planned.items():
        name = run_name(a.codec, arm, commit, a.base_commit_canonical)
        submitted.append((arm, submit_arm(a, arm, commit, name, jobs, builds, stage,
                                          clip_files)))
        print(f"dev screen {name}: {len(jobs)} encodes per chip over {len(clips)} clips",
              flush=True)
    if a.dry_run:  # planned and written: nothing submitted, no pool started
        return {"status": "staged", "commit": commit, "arms": [
            {"preset": arm.preset, "params": list(arm.params),
             "sides": arm.sides(commit, a.base_commit_canonical), "runs": {
                s: str(r) for s, r in runs.items()}} for arm, runs in submitted]}
    if not a.local:
        for chip in SERIES:
            devpool.ensure(chip, **pool)
    results = judge_all(a, submitted, commit, builds, pool)
    wall = round(time.monotonic() - started)
    print(f"{len(arms)} arm(s) in {wall} s", flush=True)
    ladders = ladder_choices(results)
    return {"status": "done", "stage": "devscreen", "codec": a.codec, "commit": commit,
            "wall_seconds": wall, "arms": results, "ladders": ladders,
            **long_window_summary(results)}


def long_window_summary(results: list[dict]) -> dict:
    """A long-window call's shares together (longwindow.shares_summary), printed."""
    rows = longwindow.shares_summary(results)
    for row in rows:
        print(longwindow.describe_summary(row), flush=True)
    return {"long_window": rows} if rows else {}


def instruction_fast_loop(a) -> bool:
    """Whether the call is the instruction fast loop: `--fast-loop` without
    `--timed-fast-loop` (owner, 2026-12-02: the default)."""
    if a.timed_fast_loop and not a.fast_loop:
        raise SystemExit("--timed-fast-loop is a fast loop's option: give --fast-loop too")
    return a.fast_loop and not a.timed_fast_loop


def ladder_choices(results: list[dict]) -> list[dict]:
    """For each change judged at two or more rungs, whether its passing rungs are monotone
    along the ladder and, if not, the nearest monotone assignment and its summed score loss
    (nceval.preset_monotone; owner, 2026-11-29: the monotone choice is the default)."""
    by_change: dict[tuple[str, ...], list[preset_monotone.RungResult]] = {}
    for result in results:
        chips = result.get("chips") or {}
        if result.get("verdict") in (NO_VERDICT, localscreen.PAID_REQUIRED) or not chips:
            continue
        # a long-window arm's rungs are compared within its key share
        change = (*result["params"], *([f"key share 1/{result['key_period']}"]
                                        if result.get("key_period") else []))
        by_change.setdefault(change, []).append(preset_monotone.RungResult(
            result["preset"], max(c["score"] for c in chips.values()),
            result["verdict"] in (IMPROVES, FAST_BETTER, FAST_BETTER_INSTR),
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
    p.add_argument("--both-param", "--base-param", dest="base_param", action="append",
                   default=[], metavar="NAME=V",
                   help="name=value on BOTH sides of every arm (base and candidate; with "
                        "--base-commit, both builds): a condition forced for the comparison, "
                        "or a base not yet accepted (a speculative chain's next step). --param "
                        "and --arm values reach the candidate only")
    p.add_argument("--commit", default="HEAD", help="the build both families run (default HEAD)")
    p.add_argument("--base-commit", help="the base family's build instead (a code change: the "
                                         "build before against --commit's, the same values)")
    p.add_argument("--k", type=float, help="CPU charge (default: each rung's front slope)")
    p.add_argument("--key-size", action="store_true",
                   help="a change that makes key frames smaller: accepted up to a score of "
                        f"+{adoption.KEY_SIZE_ALLOWANCE} (owner, 2026-11-29)")
    p.add_argument("--stage1-only", action="store_true",
                   help="an adoption screen's stage 1 alone (an end-rung check of a change already "
                        "adopted at medium): its clips' mean against the allowance, STAGE 1 PASS or "
                        "DOES NOT IMPROVE; never an adoption")
    p.add_argument("--unify", action="store_true",
                   help="a unification move (a setting made uniform across codecs or monotone "
                        "along a ladder, a special case removed): accepted up to a score of "
                        f"+{adoption.UNIFY_ALLOWANCE} (owner, 2026-11-30, shared first)")
    p.add_argument("--draw", metavar="SEED", help="the clip draw (default: the UTC date, so "
                                                  "the clips rotate daily)")
    p.add_argument("--disjoint-from", action="append", default=[], metavar="RESULT.json",
                   help="leave out every family this earlier screen coded: a fresh "
                        "confirmation (a bundle, a day's net progress); repeatable")
    p.add_argument("--fast-loop", action="store_true",
                   help="the fixed 12-clip DEV set, one stage: a ranking, never an adoption; "
                        "its CPU is perf instruction counts on this PC's general cores (no timed "
                        "encode, no timing-core lock) unless --timed-fast-loop")
    p.add_argument("--long-window", action="store_true",
                   help="--fast-loop on the long set, each arm at both key shares (1/150 on "
                        "600 frames, 1/300 on 900), judged on that window, with a key report "
                        "(longwindow.py): key and rate-control ideas; ranking only")
    p.add_argument("--timed-fast-loop", action="store_true",
                   help="--fast-loop with timed encodes: on the PC's timing cores with --local, "
                        "else on the paid chips")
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
    add_local_arguments(p)
    launch.add_arguments(p)


def add_local_arguments(p: argparse.ArgumentParser) -> None:
    p.add_argument("--local", action="store_true",
                   help="code and time on this PC instead of the paid chips (localscreen.py; "
                        "owner, 2026-12-01: shared, non-SIMD changes)")
    p.add_argument("--timing-cpus", default=",".join(map(str, localscreen.TIMING_CPUS)),
                   help="--local: the timing CPUs, one encode at a time on each")
    p.add_argument("--instruction-workers", type=int, default=None,
                   help="--local's matched subset: counted encodes at once (default "
                        f"{localscreen.INSTRUCTION_WORKERS}); the instruction fast loop: "
                        f"encodes at once (default {localscreen.FAST_LOOP_WORKERS}, never on "
                        "a timing core)")


def main(argv: list[str] | None = None) -> None:
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    sub = ap.add_subparsers(dest="step", required=True)
    add_screen_arguments(sub.add_parser("screen"))
    judge_p = sub.add_parser("judge", help="take up screens already submitted (resume)")
    # a resumed adoption screen may submit its stage 2 (`submit_arm`)
    judge_p.add_argument("--dry-run", action="store_true",
                         help="plan a stage 2 still to submit, submit nothing")
    judge_p.add_argument("runs", nargs="+", help="run names or directories (either chip's, "
                                                 "or the name without the chip)")
    judge_p.add_argument("--k", type=float, help="CPU charge (default: each rung's front slope)")
    judge_p.add_argument("--json", type=Path, help="write the result here")
    judge_p.add_argument("--record", action="store_true",
                         help="write each arm's lever-ledger row as it is judged")
    judge_p.add_argument("--pool-boxes", type=int, default=None)
    judge_p.add_argument("--idle-minutes", type=float, default=devpool.IDLE_MINUTES)
    add_local_arguments(judge_p)  # --local itself is read from the runs
    sub.add_parser("select")
    sub.add_parser("select-wide")
    sub.add_parser("select-long")
    sub.add_parser("clips")
    a = ap.parse_args(argv)
    if a.step == "select":
        write_set()
    elif a.step == "select-wide":
        write_wide_sets()
    elif a.step == "select-long":
        write_long_set()
    elif a.step == "clips":
        make_clips()
    else:
        with heartbeat.current():
            result = resume(a) if a.step == "judge" else screen(a)
        if a.json:
            a.json.write_text(json.dumps(result, indent=1) + "\n")


if __name__ == "__main__":
    main()
