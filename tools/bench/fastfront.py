#!/usr/bin/env python3
"""The fast front: how far a build moved our speed-quality front, every codec and preset, both
chips, paired against a reference build on the same boxes.

    python3 -m nceval.fastfront --commit A [--against REF ...] [--codec C ...] [--dry-run]
        [--json OUT]
    python3 tools/bench/fastfront.py auto     # main's head against the last build it measured

**A MONITOR, NOT AN ACCEPTANCE TEST.** It is the end-to-end check of progress, run by the
scheduler once a day when main moved (`auto`, from tools/dev/verify_schedule.py) and by hand
after a batch of landings. No change is ever adopted, rejected or tuned on it, so its clips
never become a tuning set; adoption stays with `nceval.quick` (tools/bench/devscreen.py).

  - **Set** (`eval/clipset/fast-front.json`): all 30 clips of the fast subset, the full CBR
    ladder (300/500/800/1200 at 720p30), the 150-frame window on every clip (a 600-frame
    history clip cut to its first 150 frames, CUTS) and, on 2 long clips, the 600-frame encode
    (keys every 150: both windows) and the single-key 600-frame encode; all 35 families. Each
    job is a job of the 11-28 history (that day's benchmark conditions) with only the build
    swapped.
  - **Paired:** the build and every reference are coded together, each clip and family's
    rungs one queue unit with the builds back to back on one box and core in alternating
    order (A B, B A, ...), so the box's level cancels in each CPU ratio and no machine factor
    is needed (2026-11-29: the history-against-pool factor added 0.5-1.0 points of noise per
    clip). Timing: the dev screens' warm pools (tools/bench/devpool.py: c8i.2xlarge and
    c8g.2xlarge, box.py, references and canaries).
  - **Quality:** the measured streams scored on this PC's GPU as the dev screens score them
    (fleet.py score; a stream already scored anywhere under bench/ is copied by SHA-256).
  - **Per preset:** against each reference (default 0.9.0 = 042fd9eb1): dJ, the set mean of
    per-clip BD-J of the build against the reference (a clip's windows averaged), dCPU, the
    set mean of per-clip log CPU ratios, and the score dJ + k dCPU with k the rung's front
    slope (nceval.front_k), with a 95 % bootstrap interval over clips. No call per preset:
    at 30 clips a preset's day-to-day move has an SE of about 0.5 points.
  - **The front** (`front_gap`): each build's front is the Pareto set of its families in
    (log Mpx/CPU-s, BD-J against x264 medium~psnr on the set), joined by chords; the front
    moved by the mean vertical gap between the build's front and the reference's over the
    speed range both span: BD-J at equal speed, negative = better. Per codec on the codec's
    own front, and overall on the combined front of every codec measured, each with a 95 %
    bootstrap interval over clips; FORWARD or BACK only when the interval excludes 0.
  - **Alert:** `auto` raises a watchdog alert (nceval.heartbeat.alert) on any BACK call.

Results: ~/nanocodec-data/bench/fastfront/results/<stamp>-<commit>.{json,txt}.
"""

from __future__ import annotations

import argparse
import datetime
import json
import math
import os
import subprocess
import sys
from pathlib import Path

import numpy as np

HERE = Path(__file__).resolve().parent
REPO = HERE.parents[1]
sys.path.insert(0, str(HERE))
sys.path.insert(0, str(REPO / "eval"))
sys.path.insert(0, str(REPO / "tools" / "dev"))
sys.path.insert(0, str(REPO / "tools" / "ci"))
import build_cache  # noqa: E402
import check_preset_monotone as preset_values  # noqa: E402  (the presets' value model)
import devpool  # noqa: E402
import devscreen  # noqa: E402
import fleet  # noqa: E402
import report  # noqa: E402
from nceval import (bdj, checkrun, front_k, heartbeat, launch, legacy_layers,  # noqa: E402
                    levers, recorded_rungs)

DATA = Path(os.environ.get("NC_DATA_ROOT", Path.home() / "nanocodec-data"))
BENCH = DATA / "bench"
SET = REPO / "eval" / "clipset" / "fast-front.json"
HOME = BENCH / "fastfront"
RUNS, RESULTS, CACHE = HOME / "runs", HOME / "results", HOME / "history-cache"
#: The set's 150-frame cuts of 600-frame history clips (kept with bench/).
CUTS = HOME / "clips"
#: `auto`'s record: the last build it measured, when, and its result.
AUTO_STATE = HOME / "auto.json"
SERIES = devscreen.SERIES
#: The reference when --against is not given (each reference is coded again, paired): 0.9.0.
DEFAULT_AGAINST = ("042fd9eb1",)
FORWARD, BACK, NEUTRAL = "FORWARD", "BACK", "neutral"
#: `auto` measures main's head at most this often: a day's landings in one run (~$1.7).
AUTO_MIN_HOURS = 20.0
AUTO_JUSTIFY = ("the daily end-to-end front check: every codec and preset on both chips, "
                "paired (owner, 2026-11-29)")
#: The window kinds: the 150-frame window (of a 150- or 600-frame encode), the 600-frame
#: window with a key every 150, the single-key 600-frame encode (`~k600`).
SHORT, LONG, SINGLE_KEY = "150", "600", "k600"
KINDS = (SHORT, LONG, SINGLE_KEY)
#: The zero line of the front's BD-J (the benchmark report's J zero, report.ZERO_FAMILY).
ZERO = report.ZERO_FAMILY["j"]
BOOTSTRAP, INTERVAL, SEED = 1000, report.INTERVAL, report.BOOTSTRAP_SEED
#: A measured build run with another commit's preset values: `<commit>@<settings commit>`.
SETTINGS_SEP = "@"
#: Values a parameter added since the settings commit takes when neither it nor the fallback
#: (a later commit with the old values restored, `--settings-fallback`) has it: the old
#: behaviour, by its doc ("fast rungs stop depth removal ... below relative quantizer 0.5",
#: c59f979bc/b8fff441f: 0 never stops, as before them).
OLD_BEHAVIOUR = {"light.planner.depth_removal_min_quantizer": 0}
#: The codecs' own parameter prefixes: one codec's parameters are never passed to another.
CODEC_PREFIXES = tuple(f"{c}." for c in preset_values.CODECS)
#: The speed grid the front gap is averaged over.
GAP_GRID = 400
#: Expected wall beyond the encodes: box launch (~2 min) and the GPU scoring pass (~5 min).
FIXED_MINUTES = 7.0


# --- the set and the history -------------------------------------------------------------

def load_set() -> dict:
    return json.loads(SET.read_text())


def history_days() -> dict[str, dict]:
    """{commit: {"day", "runs": {series: run}}} of the stored history builds."""
    return {d["commit"]: {"day": day, "runs": {s: BENCH / r for s, r in d["runs"].items()}}
            for day, d in load_set()["history"].items()}


def history_of(commit: str) -> str | None:
    """The full commit of a stored history build that `commit` names (a prefix), else None."""
    hits = [c for c in history_days() if c.startswith(commit) or commit.startswith(c)]
    return hits[0] if hits else None


def base_family(family: str, tag: str) -> tuple[str, bool]:
    """(`nanocodec-<codec>@<preset>`, single-key) of a history (`~<day>`) or measured
    (`~<commit12>`) family name."""
    name = family.replace(f"~{tag}", "")
    return name.removesuffix(report.SINGLE_KEY_SUFFIX), name.endswith(report.SINGLE_KEY_SUFFIX)


def side(points: dict[str, dict], tag: str) -> dict:
    """A build's stored points as {"q": {(family, clip, kind): [(kbps, metrics)]},
    "cpu": {(family, clip): {(encode, rung): (CPU-s, pixels, stream SHA-256)}}}. The 150-frame
    prefix of a single-key encode is left out: the 150-frame window is the keyed encode's."""
    q: dict[tuple, list] = {}
    cpu: dict[tuple, dict] = {}
    for p in points.values():
        family, single = base_family(p["family"], tag)
        clip, frames = p["input"], p["frames"]
        encode = f"{SINGLE_KEY if single else 'key'}{frames}"
        timed = not p.get("untimed")
        cpu.setdefault((family, clip), {})[(encode, p["rung"])] = (
            p.get("cpu_s_normalised", p.get("cpu_s")) if timed else None,
            frames * p["w"] * p["h"], p.get("stream_sha256"))
    test, _ = report.curves(report.with_windows(points))
    for family_name, clips in test.items():
        family, single = base_family(family_name, tag)
        for windowed, curve in clips.items():
            clip, frames = report.base_clip(windowed), curve[0]["frames"]
            if single and frames != int(LONG):
                continue
            kind = SINGLE_KEY if single else str(frames)
            q[(family, clip, kind)] = [(p["kbps_coded"], {m: report.RAW[m](p["pooled"])
                                                          for m in report.METRICS})
                                       for p in curve]
    return {"q": q, "cpu": cpu}


def zero_side(points: dict[str, dict]) -> dict[tuple, list]:
    """{(clip, kind): the zero line's curve, its points past the ladder's ends included}."""
    _, zero = report.curves(report.with_windows(points))
    out = {}
    for windowed, curve in zero.get(ZERO, {}).items():
        frames = curve[0]["frames"]
        curve = [(p["kbps_coded"], {m: report.RAW[m](p["pooled"]) for m in report.METRICS})
                 for p in curve]
        out[(report.base_clip(windowed), str(frames))] = curve
        if str(frames) == LONG:
            out[(report.base_clip(windowed), SINGLE_KEY)] = curve
    return out


def cached(name: str, sources: list[Path], make) -> dict:
    """`make()`'s result, kept under CACHE until a source file changes."""
    stamp = [[str(p), p.stat().st_size, p.stat().st_mtime] for p in sources]
    path = CACHE / f"{name}.json"
    if path.exists():
        kept = json.loads(path.read_text())
        if kept["sources"] == stamp:
            return decode(kept["data"])
    data = make()
    CACHE.mkdir(parents=True, exist_ok=True)
    partial = path.with_suffix(".part")
    partial.write_text(json.dumps({"sources": stamp, "data": encode(data)}))
    partial.rename(path)
    return data


def encode(value):
    """Tuple keys as JSON (`cached`)."""
    if isinstance(value, dict):
        return {json.dumps(k) if isinstance(k, tuple) else k: encode(v) for k, v in value.items()}
    return value


def decode(value):
    if isinstance(value, dict):
        return {(tuple(json.loads(k)) if k.startswith("[") else k): decode(v)
                for k, v in value.items()}
    if isinstance(value, list):
        return [decode(v) for v in value]
    return value


def series_files(run: Path, series: str) -> list[Path]:
    base = run / "series" / series
    return [base / "encodes.jsonl", base / "scores.jsonl"]


def history_side(commit: str, series: str) -> dict:
    """A stored history build on one chip (its CPU prices a plan: `template_jobs`), through the
    benchmark report's checks (V23, V6)."""
    entry = history_days()[commit]
    run, day = entry["runs"][series], entry["day"]

    def make() -> dict:
        jobs = {j["id"]: j for j in json.loads((run / "jobs.json").read_text())
                if j["family"].startswith(report.OURS_PREFIX) and f"~{day}" in j["family"]}
        points = next(iter(report.load_series(run, jobs).values()))
        return side(points, day)
    return cached(f"{day}-{series}", series_files(run, series), make)


def zero_line(series: str) -> dict:
    run = BENCH / load_set()["zero_runs"][series]
    clips = set(fast_subset_clips())

    def make() -> dict:
        jobs = {j["id"]: j for j in json.loads((run / "jobs.json").read_text())
                if j["family"] == ZERO and j["input"] in clips}
        return zero_side(next(iter(report.load_series(run, jobs, check_speed=False).values())))
    return cached(f"zero-{series}", series_files(run, series), make)


def fast_subset_clips() -> list[str]:
    return [c["name"] for c in json.loads((REPO / "eval" / "clipset" / "fast-subset.json")
                                          .read_text())["clips"]]


# --- the comparisons ---------------------------------------------------------------------

def bd_log(test: list, anchor: list) -> float | None:
    """log(1 + BD-J / 100) of `test` against `anchor` (the mean of the metrics' BD-rates, as
    the dev screens' dJ), or None when the curves give no BD."""
    try:
        rates = [bdj.bd(sorted(test, key=lambda x: x[0]), sorted(anchor, key=lambda x: x[0]),
                        m, report.ENVELOPE).bd_rate_percent for m in bdj.METRICS]
    except bdj.NoBd:
        return None
    return math.log1p(float(np.mean(rates)) / 100)


def kinds_of(clip: str, subset: dict) -> tuple[str, ...]:
    """The windows read on a clip: its long clips all three, the rest the short window."""
    return KINDS if clip in subset["long_clips"] else (SHORT,)


def clip_pairs(a: dict, b: dict, family: str, clips: list[str],
               subset: dict) -> dict[str, tuple[float, float]]:
    """{clip: (dJ log, dCPU log)} of build `a` against build `b` over the clips where both have
    a BD and a timed encode in common."""
    out = {}
    for clip in clips:
        kinds = kinds_of(clip, subset)
        logs = [bd_log(a["q"][key], b["q"][key]) for key in ((family, clip, k) for k in kinds)
                if key in a["q"] and key in b["q"]]
        logs = [x for x in logs if x is not None]
        ca, cb = a["cpu"].get((family, clip), {}), b["cpu"].get((family, clip), {})
        common = [k for k in set(ca) & set(cb) if ca[k][0] is not None and cb[k][0] is not None
                  and (k[0] != f"{SINGLE_KEY}{LONG}" or SINGLE_KEY in kinds)]
        if logs and common:
            out[clip] = (float(np.mean(logs)), math.log(sum(ca[k][0] for k in common)
                                                        / sum(cb[k][0] for k in common)))
    return out


def pct(log_ratio: float) -> float:
    return 100 * math.expm1(log_ratio)


def family_k(family: str) -> float:
    codec, preset = family.removeprefix(report.OURS_PREFIX).split("@")
    return front_k.resolve(codec, preset, None)[0]


def preset_row(pairs: dict[str, tuple[float, float]], family: str) -> dict:
    """A preset's figures and the 95 % bootstrap interval of its score over clips."""
    j = float(np.mean([v[0] for v in pairs.values()]))
    t = float(np.mean([v[1] for v in pairs.values()]))
    k = family_k(family)
    per_clip = np.array([100 * v[0] + k * 100 * v[1] for v in pairs.values()])
    boot = per_clip[np.random.default_rng(SEED).integers(
        0, len(per_clip), (BOOTSTRAP, len(per_clip)))].mean(axis=1)
    lo, hi = np.quantile(boot, [(1 - INTERVAL) / 2, (1 + INTERVAL) / 2])
    return {"clips": len(pairs), "dj_pct": pct(j), "dcpu_pct": pct(t), "k": k,
            "score": pct(j) + k * pct(t), "low": float(lo), "high": float(hi)}


def front_points(build: dict, zero: dict, families: list[str], clips: list[str],
                 subset: dict) -> dict[str, dict[str, tuple[float, float]]]:
    """{family: {clip: (BD-J log against the zero line, log Mpx per CPU-second)}}."""
    out: dict[str, dict] = {}
    for family in families:
        for clip in clips:
            logs = [bd_log(build["q"][(family, clip, k)], zero[(clip, k)])
                    for k in kinds_of(clip, subset)
                    if (family, clip, k) in build["q"] and (clip, k) in zero]
            logs = [x for x in logs if x is not None]
            timed = [(c, px) for (encode, _), (c, px, _sha) in build["cpu"].get((family, clip),
                                                                                {}).items()
                     if c is not None and (encode != f"{SINGLE_KEY}{LONG}"
                                           or SINGLE_KEY in kinds_of(clip, subset))]
            if logs and timed:
                speed = sum(px for _, px in timed) / sum(c for c, _ in timed) / 1e6
                out.setdefault(family, {})[clip] = (float(np.mean(logs)), math.log(speed))
    return out


def pareto(points: list[tuple[float, float]]) -> list[tuple[float, float]]:
    """The (log speed, BD-J) points no other point beats on both (faster and lower J),
    by speed."""
    front, best = [], math.inf
    for x, j in sorted(points, key=lambda p: (-p[0], p[1])):
        if j < best:
            front.append((x, j))
            best = j
    return sorted(front)


def front_gap(a: list[tuple[float, float]], b: list[tuple[float, float]]) -> float | None:
    """The mean of front(a) - front(b) in BD-J over the log speed range both fronts span
    (each front its Pareto points joined by chords); None when the ranges do not meet."""
    if not a or not b:
        return None
    fa, fb = pareto(a), pareto(b)
    lo, hi = max(fa[0][0], fb[0][0]), min(fa[-1][0], fb[-1][0])
    if hi < lo:
        return None
    grid = np.linspace(lo, hi, GAP_GRID) if hi > lo else np.array([lo])
    ja = np.interp(grid, [p[0] for p in fa], [p[1] for p in fa])
    jb = np.interp(grid, [p[0] for p in fb], [p[1] for p in fb])
    return float(np.mean(ja - jb))


def family_point(per_clip: dict[str, tuple[float, float]], clips) -> tuple[float, float]:
    """(log speed, BD-J %) of one family over `clips` (the set mean of its clips' logs)."""
    js = [per_clip[c][0] for c in clips if c in per_clip]
    xs = [per_clip[c][1] for c in clips if c in per_clip]
    return float(np.mean(xs)), pct(float(np.mean(js)))


def gaps(fa: dict, fb: dict, families: list[str], clips: list[str]) -> dict:
    """The front gap per codec and overall, each with its bootstrap interval over clips."""
    codecs = sorted({codec_of(f) for f in families})
    groups = {**{c: [f for f in families if codec_of(f) == c] for c in codecs}, "all": families}
    rng = np.random.default_rng(SEED)
    draws = [clips] + [list(rng.choice(clips, len(clips))) for _ in range(BOOTSTRAP)]
    values: dict[str, list[float]] = {g: [] for g in groups}
    for draw in draws:
        pa = {f: family_point(fa[f], draw) for f in families if f in fa}
        pb = {f: family_point(fb[f], draw) for f in families if f in fb}
        for group, members in groups.items():
            gap = front_gap([pa[f] for f in members if f in pa], [pb[f] for f in members if f in pb])
            values[group].append(gap if gap is not None else math.nan)
    out = {}
    for group, vals in values.items():
        point, rest = vals[0], np.array(vals[1:])
        rest = rest[~np.isnan(rest)]
        lo, hi = (np.quantile(rest, [(1 - INTERVAL) / 2, (1 + INTERVAL) / 2]) if len(rest)
                  else (math.nan, math.nan))
        call = FORWARD if hi < 0 else BACK if lo > 0 else NEUTRAL
        out[group] = {"gap": point, "low": float(lo), "high": float(hi), "call": call}
    full = {f: family_point(fa[f], clips) for f in families if f in fa}
    base = {f: family_point(fb[f], clips) for f in families if f in fb}
    out["front"] = {"build": front_members(full), "reference": front_members(base)}
    return out


def front_members(points: dict[str, tuple[float, float]]) -> list[dict]:
    front = set(pareto(list(points.values())))
    return [{"family": f, "mpx_per_cpu_s": math.exp(x), "bd_j_pct": j}
            for f, (x, j) in sorted(points.items(), key=lambda kv: -kv[1][0]) if (x, j) in front]


def codec_of(family: str) -> str:
    return family.removeprefix(report.OURS_PREFIX).split("@")[0]


def compare(a: dict, b: dict, zero: dict, families: list[str], clips: list[str],
            subset: dict) -> dict:
    """One build against one reference on one chip: the preset rows, the per-codec mean
    scores and the front gaps."""
    rows = {}
    for family in families:
        pairs = clip_pairs(a, b, family, clips, subset)
        if pairs:
            rows[family] = preset_row(pairs, family)
    codecs = sorted({codec_of(f) for f in rows})
    mean_scores = {c: float(np.mean([r["score"] for f, r in rows.items() if codec_of(f) == c]))
                   for c in codecs}
    fa = front_points(a, zero, families, clips, subset)
    fb = front_points(b, zero, families, clips, subset)
    return {"presets": rows, "mean_score": mean_scores,
            "mean_score_all": float(np.mean(list(mean_scores.values()))) if mean_scores else None,
            "fronts": gaps(fa, fb, families, clips)}


# --- measuring a new build ----------------------------------------------------------------

def short_window(job: dict) -> dict:
    """A 600-frame history job (keys every 150) as its 150-frame twin: the set codes only the
    long clips at 600 frames."""
    argv = list(job["argv"])
    argv[argv.index("--frames") + 1] = SHORT
    return {**job, "frames": int(SHORT), "windows": [int(SHORT)], "argv": argv}


def template_jobs(series: str, subset: dict, codecs: list[str] | None) -> list[dict]:
    """The set's jobs of the template history day (its benchmark conditions), with each
    job's history CPU as its expected seconds (the queue hands out the longest first); a
    short clip of the set whose history encode is 600 frames gets its 150-frame twin. A job's
    `base_family` has today's name of its rung (nceval.recorded_rungs), its command the day's
    (`planned_for`); a rung retired since is left out."""
    template = history_days()[history_of(subset["template_commit"])]
    run, day = template["runs"][series], template["day"]
    clips, longs = set(subset["clips"]), set(subset["long_clips"])
    stored = history_side(history_of(subset["template_commit"]), series)["cpu"]
    jobs = []
    for job in json.loads((run / "jobs.json").read_text()):
        family, single = base_family(job["family"], day)
        if job["input"] not in clips or not family.startswith(report.OURS_PREFIX) \
                or f"~{day}" not in job["family"] or (codecs and codec_of(family) not in codecs):
            continue
        if single and job["input"] not in longs:
            continue
        encode = f"{SINGLE_KEY if single else 'key'}{job['frames']}"
        recorded = job["argv"]  # the archived command, before any window or layer change
        expected = stored.get((family, job["input"]), {}).get((encode, job["rung"]))
        seconds = expected[0] if expected and expected[0] else 10.0
        if job["frames"] > int(SHORT) and job["input"] not in longs:
            job, seconds = short_window(job), seconds * int(SHORT) / job["frames"]
        # The day's command as a newer build must run it to code what the day coded
        # (nceval.legacy_layers); the stored argv is kept beside it when they differ.
        argv, translated = legacy_layers.current_argv(job["argv"], job["history_commit"])
        named = recorded_rungs.today_family(family, recorded, job["history_commit"])
        if named is None:
            continue
        jobs.append({**{k: v for k, v in job.items() if not k.startswith("history_")},
                     "argv": argv, **({"argv_recorded": recorded} if translated else {}),
                     "base_family": named, "planned_for": job["history_commit"],
                     "single_key": single, "expected_s": seconds})
    return jobs


def tag_of(key: str) -> str:
    """A measured build's family tag: `<commit12>`, or `<commit12>-at-<settings9>` for a build
    run with another commit's preset values (`settings_params`)."""
    commit, _, settings = key.partition(SETTINGS_SEP)
    return commit[:12] + (f"-at-{settings[:9]}" if settings else "")


def build_jobs(templates: list[dict], builds: dict[str, dict], name: str) -> list[dict]:
    """Each measured build's twin of every template job, family `<base>~<tag>` (`tag_of`; a
    build's `params`, {family: [name=value]}, are added to its jobs' argv), its rung by the name
    that build has for it; a rung one of the builds lacks is not coded, and said. A unit is
    one clip and family's rungs, as many in a row as fill fleet.UNIT_SECONDS of expected work
    (at least one), the builds back to back on one box and core in alternating order along the
    ladder (A B, B A, ...). Whole clip-and-family units held up to 8 slow 600-frame encodes on
    one box (2026-11-29 pipe-clean: its last units set the wall, ~12 min each); one-job units
    spent most of a box's time on the hand-outs (the next run: ~3 jobs a minute a box)."""
    order = sorted(builds)
    jobs, rung_index, filling, lacking = [], {}, {}, {}
    for t in templates:
        try:
            commands = {key: recorded_rungs.current_argv(
                t["codec"], t["argv"], t["planned_for"], builds[key]["commit"]) for key in order}
        except recorded_rungs.UnknownRung as why:
            lacking[t["base_family"]] = str(why)
            continue
        family_unit = f"{t['input']}|{t['base_family']}{'~k600' if t['single_key'] else ''}"
        index = rung_index.get(family_unit, 0)
        rung_index[family_unit] = index + 1
        seconds = t["expected_s"] * len(order)
        chunk, held = filling.get(family_unit, (0, 0.0))
        if held and held + seconds > fleet.UNIT_SECONDS:
            chunk, held = chunk + 1, 0.0
        filling[family_unit] = (chunk, held + seconds)
        unit = f"{family_unit}|{chunk}"
        sides = order if index % 2 == 0 else order[::-1]
        for position, key in enumerate(sides):
            build, tag = builds[key], tag_of(key)
            family = f"{t['base_family']}~{tag}" + (report.SINGLE_KEY_SUFFIX if t["single_key"]
                                                     else "")
            job = {k: v for k, v in t.items()
                   if k not in ("base_family", "single_key", "planned_for")}
            named, renamed = commands[key]
            if renamed:
                job.setdefault("argv_recorded", t["argv"])
            argv = devscreen.with_params([f"{{BIN}}/nanocodec-{build['commit'][:12]}",
                                          *named[1:]],
                                         build.get("params", {}).get(t["base_family"], []))
            jobs.append({**job, "family": family,
                         "id": f"{name}/{family}|{t['input']}|cbr{t['rung']}", "argv": argv,
                         "binary_source": str(build["binary"]),
                         "binary_sha256": fleet.sha256(build["binary"]),
                         "unit": unit, "unit_order": len(order) * index + position})
    for family, why in sorted(lacking.items()):
        print(f"!!! {family} is not compared: {why}", flush=True)
    return jobs


#: Each run's builds, {tag: key}, written beside its jobs (`collect` reads it).
BUILDS_FILE = "builds.json"


def cut_clip(source: Path, frame_bytes: int) -> Path:
    """The first 150 frames of a 600-frame history clip, made once under CUTS (box.py checks
    that a clip holds exactly its job's frames, V9). The history's stage holds links, which
    zstd skips unless given the file itself."""
    cut = CUTS / source.name
    wanted = frame_bytes * int(SHORT)
    if not cut.exists():
        CUTS.mkdir(parents=True, exist_ok=True)
        partial = cut.with_suffix(".part")
        subprocess.run(f"zstd -dcq {source.resolve()} | head -c {wanted} | zstd -q -f "
                       f"-o {partial}", shell=True, check=True)
        size = int(subprocess.run(f"zstd -dcq {partial} | wc -c", shell=True, check=True,
                                  capture_output=True, text=True).stdout)
        if size != wanted:
            partial.unlink()
            raise SystemExit(f"{source.name}: a 150-frame cut of {size} bytes, not {wanted}")
        partial.rename(cut)
    return cut


def make_run(name: str, series: str, jobs: list[dict], clips_from: Path, keys: list[str],
             cuts: set[str]) -> Path:
    """One chip's run directory: its jobs, its builds and its clips (links to the history's,
    or for `cuts`, the 600-frame history clips coded at 150 frames, to their cuts)."""
    run = RUNS / f"{name}-{series}"
    (run / "stage" / "clips").mkdir(parents=True)
    (run / "series" / series).mkdir(parents=True)
    (run / "jobs.json").write_text(json.dumps(jobs, indent=0) + "\n")
    (run / BUILDS_FILE).write_text(json.dumps({tag_of(k): k for k in keys}, indent=1) + "\n")
    for clip, job in sorted({j["input"]: j for j in jobs}.items()):
        source = clips_from / f"{clip}.yuv.zst"
        if clip in cuts:
            source = cut_clip(source, job["w"] * job["h"] * 3 // 2)
        (run / "stage" / "clips" / f"{clip}.yuv.zst").symlink_to(source.resolve())
    return run


def plan_cost(jobs_by_series: dict[str, list[dict]]) -> tuple[float, float]:
    """(expected minutes, expected USD): the history CPU of the jobs on boxes at the pools'
    prices, the wall as the pools' auto size codes them (devpool: 10 min of work per box)."""
    usd, minutes = 0.0, 0.0
    for series, jobs in jobs_by_series.items():
        box_hours = sum(j["expected_s"] for j in jobs) * devpool.BOX_OVERHEAD / 3600
        usd += box_hours * devpool.BOX_USD_PER_HOUR[series]
        longest = max((j["expected_s"] for j in jobs), default=0) / 60
        minutes = max(minutes, devpool.DEMAND_MINUTES + longest)
    return FIXED_MINUTES + minutes, usd


def gate(builds: int, codecs: list[str] | None, a) -> None:
    """The launch gate (nceval.launch): the plan's encodes, minutes and USD, priced from the
    template jobs' history CPU, before any build or box."""
    subset = load_set()
    templates = {s: template_jobs(s, subset, codecs) for s in SERIES}
    minutes, usd = plan_cost({s: t * builds for s, t in templates.items()})
    encodes = builds * sum(len(t) for t in templates.values())
    launch.gate(f"fast front: {builds} build(s), {encodes} encodes over both chips on the "
                "warm pools", minutes, usd, a.justify)
    print(f"plan: {encodes} encodes, ~{minutes:.0f} min, ~${usd:.2f}", flush=True)


def measure(builds: dict[str, dict], codecs: list[str] | None, a) -> dict[str, dict[str, dict]]:
    """Code the subset with each build ({key: {"commit", "binaries": {machine: path},
    "params"}}) on both chips' pools, score it, and give {key: {series: side}}."""
    subset = load_set()
    stamp = datetime.datetime.now(datetime.timezone.utc).strftime("%Y%m%d-%H%M%S")
    name = f"{stamp}-{'-'.join(tag_of(k)[:9] for k in sorted(builds))}"
    jobs_by_series, runs = {}, {}
    for series in SERIES:
        machine = SERIES[series][0]
        jobs_by_series[series] = build_jobs(template_jobs(series, subset, codecs), {
            k: {**b, "binary": b["binaries"][machine]} for k, b in builds.items()}, name)
    RUNS.mkdir(parents=True, exist_ok=True)
    template = history_days()[history_of(subset["template_commit"])]
    for series, (machine, _) in SERIES.items():
        clips_from = template["runs"][series] / "stage" / "clips"
        runs[series] = make_run(name, series, jobs_by_series[series], clips_from, list(builds),
                                cut_clips(series, subset))
        clip_files = sorted((runs[series] / "stage" / "clips").iterdir())
        # a pool staged before keeps its reference build; the subset's clips are added
        devpool.stage(series, builds[sorted(builds)[0]]["binaries"][machine],
                      devscreen.X264[machine],
                      clip_files)
        devpool.submit(series, runs[series], jobs_by_series[series])
        print(f"fast front {runs[series].name}: {len(jobs_by_series[series])} encodes",
              flush=True)
    pool = {"boxes": None, "idle_minutes": devpool.IDLE_MINUTES}
    for series in SERIES:
        devpool.ensure(series, **pool)
    return collect(runs, pool)


def cut_clips(series: str, subset: dict) -> set[str]:
    """The set's short clips whose history encode is 600 frames (`short_window`)."""
    template = history_days()[history_of(subset["template_commit"])]["runs"][series]
    return {j["input"] for j in json.loads((template / "jobs.json").read_text())
            if j["frames"] > int(SHORT) and j["input"] in subset["clips"]
            and j["input"] not in subset["long_clips"]}


def run_builds(run: Path) -> dict[str, str]:
    """{tag: build key} of a run (its BUILDS_FILE; a run written before it: its commits)."""
    if (run / BUILDS_FILE).exists():
        return json.loads((run / BUILDS_FILE).read_text())
    commits = {build_cache.canonical(j["argv"][0].rsplit("nanocodec-", 1)[1])
               for j in json.loads((run / "jobs.json").read_text())}
    return {tag_of(c): c for c in commits}


def under_todays_names(points: dict[str, dict], run: Path) -> dict[str, dict]:
    """A run's points, each family by today's name of the rung its command ran on its own build
    (a run from before a rename, or one that asked a renamed ladder for an old name, is read as
    what it coded); a rung retired since left out."""
    commits = {tag: key.partition(SETTINGS_SEP)[0] for tag, key in run_builds(run).items()}
    argvs = {j["id"]: j["argv"] for j in json.loads((run / "jobs.json").read_text())}
    named = {i: recorded_rungs.today_family(p["family"], argvs[i],
                                            commits[p["family"].split("~")[1]])
             for i, p in points.items()}
    return {i: {**p, "family": named[i]} for i, p in points.items() if named[i]}


def collect(runs: dict[str, Path], pool: dict) -> dict[str, dict[str, dict]]:
    """Each chip's run once its pool has routed it, scored (c8i first: c8g copies its scores by
    stream SHA-256) even when some jobs were quarantined (a preset then compares over the
    clips and windows it has, and the result lists what is missing), as {commit: {series:
    side}}."""
    decoder = Path(json.loads((runs["c8i"] / "jobs.json").read_text())[0]["binary_source"])
    out: dict[str, dict[str, dict]] = {}
    for series in ("c8i", "c8g"):
        run = runs[series]
        why = devscreen.wait_routed(run, series, pool)
        if why:
            print(f"{series}: {why}", flush=True)
        if devscreen.run_step(devscreen.score_command(run, series), run / "fastfront.log",
                              devscreen.score_env(decoder)):
            print(f"{series}: scoring failed ({run / 'fastfront.log'})", flush=True)
        points = under_todays_names(devscreen.load_points(run), run)
        for tag, key in run_builds(run).items():
            own = {i: p for i, p in points.items() if p["family"].split("~")[1] == tag}
            out.setdefault(key, {})[series] = side(own, tag)
    for series, run in runs.items():  # a scored stream is not kept (the bench entry's rule)
        if devpool.done(run, series):
            fleet.prune(run, series, modes=("cbr",))
    return out


# --- settings: one commit's code with another's preset values ----------------------------

def effective_values(ref: str) -> dict[tuple[str, str], dict]:
    """{(codec, rung): {parameter: value}} at `ref`: the engine default, the codec's
    DEFAULT_PARAMS, slowest.toml on the codec's slowest rung, then the rung's own file (the
    model of tools/ci/check_preset_monotone.py, which nc_encoder::presets follows). The rungs by
    today's names (nceval.recorded_rungs), those retired since left out."""
    tree = preset_values.Tree(ref)
    engine = preset_values.engine_defaults(tree)
    bundle = preset_values.pins(tree.read(preset_values.SLOWEST_BUNDLE) or "")
    out = {}
    for codec in preset_values.CODECS:
        ladder = preset_values.rungs(tree, codec)
        medium = {**engine, **preset_values.codec_defaults(tree, codec)}
        for rung in ladder:
            values = dict(medium)
            if rung == ladder[-1] and rung != "medium":
                values.update({k: v for k, (v, _) in bundle.items()})
            if rung != "medium":
                text = tree.read(f"{preset_values.PRESETS}/{codec}/{rung}.toml") or ""
                values.update({k: v for k, (v, _) in preset_values.pins(text).items()})
            out[(codec, recorded_rungs.today_stem(codec, rung, ref))] = values
    return {key: values for key, values in out.items() if key[1]}


def settings_params(commit: str, settings: str, fallback: str | None) -> tuple[dict, list]:
    """({family: [name=value]}: what makes `commit`'s build code with `settings`' preset
    values, and the notes on what could not be set). A parameter `settings` lacks (added
    since) takes `fallback`'s value (a commit that restored old values with the new code),
    else OLD_BEHAVIOUR's; one neither has keeps `commit`'s value (noted). Another codec's
    parameters are left out; a non-numeric value is noted and kept."""
    new, old = effective_values(commit), effective_values(settings)
    back = effective_values(fallback) if fallback else {}
    params, notes = {}, []
    for (codec, rung), values in sorted(new.items()):
        family = f"{report.OURS_PREFIX}{codec}@{rung}"
        if (codec, rung) not in old:
            notes.append(f"{family}: no such rung at {settings[:9]}; its own values kept")
            continue
        pinned = []
        for name, value in sorted(values.items()):
            if name.startswith(CODEC_PREFIXES) and not name.startswith(f"{codec}."):
                continue
            was = old[(codec, rung)].get(name, back.get((codec, rung), {}).get(
                name, OLD_BEHAVIOUR.get(name)))
            if was is None:
                notes.append(f"{family}: {name} has no old value; kept {value}")
            elif isinstance(was, str) or isinstance(value, str):
                if was != value:
                    notes.append(f"{family}: {name} is {was!r} against {value!r}; kept")
            elif was != value:
                pinned.append(f"{name}={int(was) if float(was).is_integer() else was}")
        params[family] = pinned
    return params, notes


# --- the command --------------------------------------------------------------------------

def resolve_builds(a) -> tuple[str, list[str]]:
    """(the judged build's key, the references' keys): a commit, or with --settings-of
    `<commit>@<settings commit>`."""
    commit = build_cache.canonical(a.commit)
    if a.settings_of:
        commit += SETTINGS_SEP + build_cache.canonical(a.settings_of)
    refs = [history_of(r) or build_cache.canonical(r) for r in (a.against or DEFAULT_AGAINST)]
    return commit, refs


def build_specs(keys: list[str], a) -> dict[str, dict]:
    """Each measured build's commit, release binaries and parameters (`settings_params`)."""
    specs = {}
    for key in keys:
        commit, _, settings = key.partition(SETTINGS_SEP)
        params, notes = settings_params(commit, settings, a.settings_fallback) if settings \
            else ({}, [])
        for note in notes:
            print(f"settings: {note}", flush=True)
        binaries = devscreen.binaries(commit)
        for family, pinned in params.items():  # before any box: an unknown name is refused
            checkrun.check_known(binaries["x86_64"], codec_of(family),
                                 levers.pairs_to_dict(pinned))
        specs[key] = {"commit": commit, "binaries": binaries, "params": params, "notes": notes}
    return specs


def run(a) -> dict:
    """The build and each reference coded together on the pools (paired), then compared."""
    subset = load_set()
    clips = subset["clips"]
    commit, refs = resolve_builds(a)
    codecs = a.codec or None
    families = sorted({j["base_family"] for j in template_jobs("c8i", subset, codecs)})
    keys = list(dict.fromkeys([commit, *refs]))
    if a.resume:  # a run already submitted (its process gone): collect it, code nothing
        runs = {series: RUNS / f"{a.resume}-{series}" for series in SERIES}
        for series, run_dir in runs.items():
            devpool.adopt(series, run_dir)
        sides = collect(runs, {"boxes": None, "idle_minutes": devpool.IDLE_MINUTES})
    else:
        gate(len(keys), codecs, a)  # before any build or box
        if a.dry_run:
            return {"status": "dry run"}
        sides = measure(build_specs(keys, a), codecs, a)
    unpaired = []
    for name in a.against_measured or []:  # an earlier run's builds: other boxes, unpaired
        earlier = collect({s: RUNS / f"{name}-{s}" for s in SERIES},
                          {"boxes": None, "idle_minutes": devpool.IDLE_MINUTES})
        for key, by_series in earlier.items():
            if key != commit:
                sides[key] = by_series
                refs.append(key)
                unpaired.append(key)
    result = {"commit": commit, "against": refs, "unpaired": unpaired, "codecs": codecs or "all",
              "clips": clips,
              "date": datetime.datetime.now(datetime.timezone.utc).isoformat(timespec="seconds"),
              "monitor_only": True, "chips": {}}
    for series in SERIES:
        zero = zero_line(series)
        result["chips"][series] = {ref: compare(sides[commit][series], sides[ref][series], zero,
                                                families, clips, subset)
                                   for ref in refs if ref != commit}
    return result


def back_calls(result: dict) -> list[str]:
    """Each codec's or the combined front's BACK call, as one line each."""
    return [f"{series}: {'combined front' if group == 'all' else group} BACK "
            f"{g['gap']:+.2f} % [{g['low']:+.2f}, {g['high']:+.2f}] since {label(ref)}"
            for series, by_ref in result["chips"].items() for ref, comparison in by_ref.items()
            for group, g in comparison["fronts"].items()
            if group != "front" and g["call"] == BACK]


def other_runs_alive() -> list[str]:
    """The command lines of other live fast-front processes (manual or auto, from building to
    scoring), this process and its parents left out."""
    own, pid = set(), os.getpid()
    while pid > 1:
        own.add(pid)
        try:
            pid = int(Path(f"/proc/{pid}/stat").read_text().rsplit(")", 1)[1].split()[1])
        except (OSError, ValueError, IndexError):
            break
    found = []
    for proc in Path("/proc").iterdir():
        if not proc.name.isdigit() or int(proc.name) in own:
            continue
        try:
            argv = (proc / "cmdline").read_bytes().split(b"\0")
        except OSError:
            continue
        words = [w.decode(errors="replace") for w in argv if w]
        if any(w.endswith("fastfront.py") or w == "nceval.fastfront" for w in words) \
                and "validate" not in words:
            found.append(" ".join(words))
    return found


def in_lineage(commit: str, head: str) -> bool:
    return subprocess.run(["git", "-C", str(REPO), "merge-base", "--is-ancestor", commit, head],
                          capture_output=True).returncode == 0


def last_measured(head: str) -> tuple[str, str] | None:
    """(commit, date) of the newest whole-front result (every codec, the build's own
    settings) of a build in main's lineage, manual or auto."""
    best = None
    for path in RESULTS.glob("*.json"):
        try:
            result = json.loads(path.read_text())
        except (OSError, json.JSONDecodeError):
            continue
        commit, date = result.get("commit", ""), result.get("date", "")
        if result.get("codecs") != "all" or SETTINGS_SEP in commit or not commit or not date:
            continue
        if (best is None or date > best[1]) and in_lineage(commit, head):
            best = (commit, date)
    return best


def auto(a) -> int:
    """The scheduler's run: main's head, paired against the last whole-front build measured
    in main's lineage (any run, manual or auto; else DEFAULT_AGAINST); skipped while another
    fast front runs, when main has not moved since, or when the last one started under
    AUTO_MIN_HOURS ago; an alert on any BACK call."""
    state = json.loads(AUTO_STATE.read_text()) if AUTO_STATE.exists() else {}
    head = build_cache.canonical(a.commit)
    alive = other_runs_alive()
    if alive:
        print(f"fast front: another run is in flight ({alive[0][:120]})")
        return 0
    now_dt = datetime.datetime.now(datetime.timezone.utc)
    last = last_measured(head)
    candidates = [x for x in (last, (state.get("commit"), state.get("started"))) if x and x[0]]
    reference = max(candidates, key=lambda x: x[1] or "")[0] if candidates else None
    if reference == head:
        print(f"fast front: {head[:9]} already measured")
        return 0
    for _, started in candidates:
        if started and (now_dt - datetime.datetime.fromisoformat(started)).total_seconds() \
                < AUTO_MIN_HOURS * 3600:
            print(f"fast front: the last run started {started}, under {AUTO_MIN_HOURS:g} h ago")
            return 0
    a.commit, a.against = head, [reference] if reference else None
    a.justify = a.justify or AUTO_JUSTIFY
    now = now_dt.isoformat(timespec="seconds")
    AUTO_STATE.parent.mkdir(parents=True, exist_ok=True)
    AUTO_STATE.write_text(json.dumps({**state, "started": now, "running": head}, indent=1) + "\n")
    result = run(a)
    path = save(result)
    print(describe(result))
    backs = back_calls(result)
    for line in backs:
        heartbeat.alert("fastfront", f"{head[:9]} {line} (results: {path})")
    AUTO_STATE.write_text(json.dumps({"commit": head, "started": now, "result": str(path),
                                      "back": backs}, indent=1) + "\n")
    return 1 if backs else 0


def label(key: str) -> str:
    entry = history_days().get(key)
    return f"{entry['day']} ({key[:9]})" if entry else tag_of(key)


def describe(result: dict) -> str:
    lines = [f"FAST FRONT (a monitor, never an acceptance test) of {result['commit'][:12]} "
             f"against {', '.join(label(r) for r in result['against'])}, paired on the same "
             f"boxes; codecs: {result['codecs']}; {len(result['clips'])} clips"]
    if result.get("unpaired"):
        lines.append("  UNPAIRED (an earlier run's boxes): "
                     + ", ".join(label(r) for r in result["unpaired"]))
    for series, by_ref in result["chips"].items():
        refs = list(by_ref)
        if all(by_ref[r]["mean_score_all"] is None for r in refs):
            lines.append(f"\n{series}: no presets measured (its request was not coded)")
            continue
        lines.append(f"\n{series}: score = dJ + k dCPU (%, negative = better) [95 % interval "
                     "over clips]; calls per codec only, when the front's interval excludes 0")
        lines.append(f"  {'preset':24s}" + "".join(f" | vs {label(r):22s} dJ    dCPU  score "
                                                  "[interval]   " for r in refs))
        families = sorted({f for r in refs for f in by_ref[r]["presets"]})
        for family in families:
            cells = []
            for r in refs:
                row = by_ref[r]["presets"].get(family)
                cells.append(f" | {row['dj_pct']:+6.2f} {row['dcpu_pct']:+6.1f} "
                             f"{row['score']:+6.2f} [{row['low']:+.2f}, {row['high']:+.2f}]"
                             + " " * 12 if row else " | " + "-" * 46)
            lines.append(f"  {family.removeprefix(report.OURS_PREFIX):24s}" + "".join(cells))
        for group in [*sorted({codec_of(f) for f in families}), "all"]:
            cells = []
            for r in refs:
                g = by_ref[r]["fronts"][group]
                mean = by_ref[r]["mean_score_all"] if group == "all" else \
                    by_ref[r]["mean_score"].get(group)
                cells.append(f" | front {g['gap']:+6.2f} [{g['low']:+.2f}, {g['high']:+.2f}] "
                             f"{g['call']:8s} mean score {mean:+.2f}")
            lines.append(f"  {('FRONT ' + group) if group != 'all' else 'COMBINED FRONT':24s}"
                         + "".join(cells))
        summary = "; ".join(
            f"{by_ref[r]['fronts']['all']['gap']:+.2f} % [{by_ref[r]['fronts']['all']['low']:+.2f},"
            f" {by_ref[r]['fronts']['all']['high']:+.2f}] since {label(r)}" for r in refs)
        lines.append(f"  {series}: the front moved {summary} (BD-J at equal speed)")
    return "\n".join(lines)


def save(result: dict) -> Path:
    RESULTS.mkdir(parents=True, exist_ok=True)
    stamp = datetime.datetime.now(datetime.timezone.utc).strftime("%Y%m%d-%H%M%S")
    path = RESULTS / f"{stamp}-{result['commit'][:12]}.json"
    path.write_text(json.dumps(result, indent=1) + "\n")
    path.with_suffix(".txt").write_text(describe(result) + "\n")
    return path


def main(argv: list[str] | None = None) -> None:
    ap = argparse.ArgumentParser(
        prog="python3 -m nceval.fastfront",
        description="The fast front: a MONITOR of how far a build moved the speed-quality "
                    "front (every codec and preset, both chips, 30 clips), paired against a "
                    "reference build on the same boxes. Never an acceptance test: no change "
                    "is adopted on it, so its clips never become a tuning set (use "
                    "nceval.quick).",
        epilog="`auto` is the scheduler's daily run: main's head against the last build it "
               "measured, with an alert on any BACK call.")
    ap.add_argument("step", nargs="?", choices=("run", "auto"), default="run")
    ap.add_argument("--commit", default="HEAD", help="the build to judge (default HEAD)")
    ap.add_argument("--against", action="append", metavar="REF",
                    help="a reference build, coded again beside the build (repeatable; "
                         "default 0.9.0 = 042fd9eb1)")
    ap.add_argument("--codec", action="append", metavar="C",
                    help="only this codec (repeatable; default every codec)")
    ap.add_argument("--settings-of", metavar="REF",
                    help="run --commit's code with REF's preset values (engine and codec "
                         "defaults and preset files) where its build has the parameter: the "
                         "code's own effect against REF")
    ap.add_argument("--settings-fallback", metavar="REF",
                    help="with --settings-of: the values of parameters added since, from this "
                         "commit (one that restored the old values with newer code)")
    ap.add_argument("--against-measured", action="append", metavar="RUN",
                    help="also compare against every build of an earlier fast-front run (its "
                         "name under bench/fastfront/runs, without the chip): UNPAIRED, other "
                         "boxes")
    ap.add_argument("--dry-run", action="store_true", help="plan and price; submit nothing")
    ap.add_argument("--resume", metavar="RUN",
                    help="collect a run already submitted (its name under bench/fastfront/runs, "
                         "without the chip) instead of coding again; give the same --commit "
                         "and --against")
    ap.add_argument("--json", type=Path, help="also write the result here")
    launch.add_arguments(ap)
    a = ap.parse_args(argv)
    with heartbeat.current():
        if a.step == "auto":
            raise SystemExit(auto(a))
        result = run(a)
    if result.get("status") == "dry run":
        return
    path = save(result)
    print(describe(result))
    print(f"\nresults: {path}")
    if a.json:
        a.json.write_text(json.dumps(result, indent=1) + "\n")


if __name__ == "__main__":
    main()
