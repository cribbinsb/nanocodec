#!/usr/bin/env python3
"""The fast front: how far a build moved our speed-quality front, from a small fixed subset of
the history measurement, every codec and preset, both chips.

    python3 -m nceval.fastfront --commit A [--against REF ...] [--codec C ...] [--calibrate]
        [--dry-run] [--json OUT]
    python3 tools/bench/fastfront.py validate      # the subset against the full history

**A MONITOR, NOT AN ACCEPTANCE TEST.** It is an end-to-end sanity check of progress, run after
a batch of landings or daily. No change is ever adopted, rejected or tuned on it, so its clips
never become a tuning set; acceptance stays with `nceval.quick` (tools/bench/devscreen.py).

  - **Subset** (`eval/clipset/fast-front.json`): 10 of the history's 30 fast-subset clips,
    the full CBR ladder (300/500/800/1200 at 720p30), the 150-frame window on 8 short clips
    and, on 2 long clips, the 600-frame encode (keys every 150: both windows) and the
    single-key 600-frame encode; all 35 families: 1680 encodes per build and chip. Chosen
    offline from the stored history (`validate`): it calls the direction of every history
    move that exceeds the noise.
  - **Reuse:** a build already in the history (its days in the set file: 11-25, 11-27, 11-28
    = 0.9.0) is read from the stored history runs, its quality and its CPU, with no encode. A
    new build is measured on the subset only: the 11-28 history jobs as templates (that
    day's benchmark conditions), the build's release binary in place of the day's.
  - **Timing:** the dev screens' warm pools (tools/bench/devpool.py: c8i.2xlarge and
    c8g.2xlarge, box.py, references and canaries; the history timed the same CPU generations
    on whole metal boxes). A measured CPU is scaled to the history's machines by one factor
    per chip (`eval/configs/fastfront-calibration.json`), measured once by `--calibrate`:
    a history build timed on the pools beside the new build, its CPU against its stored
    history CPU. A factor whose interval holds 1 is stored as 1 (the two agree within noise).
  - **Quality:** the measured streams scored on this PC's GPU as the dev screens score them
    (fleet.py score; a stream already scored anywhere under bench/ is copied by SHA-256).
  - **Per preset:** against each reference (default 11-25 = 93af58229 and 0.9.0 =
    042fd9eb1): dJ, the set mean of per-clip BD-J of the build against the reference (a
    clip's windows averaged), dCPU, the set mean of per-clip log CPU ratios, and the score
    dJ + k dCPU with k the rung's front slope (nceval.front_k): FORWARD at or below
    -CALL_THRESHOLD, BACK at or above it, NEUTRAL between.
  - **The front** (`front_gap`): each build's front is the Pareto set of its families in
    (log Mpx/CPU-s, BD-J against x264 medium~psnr on the subset), joined by chords; the
    front moved by the mean vertical gap between the build's front and the reference's over
    the speed range both span: BD-J at equal speed, negative = better. Per codec on the
    codec's own front, and overall on the combined front of every codec measured, each with
    a 95 % bootstrap interval over clips; FORWARD or BACK when the interval excludes 0.

Results: ~/nanocodec-data/bench/fastfront/results/<stamp>-<commit>.{json,txt}.
"""

from __future__ import annotations

import argparse
import datetime
import json
import math
import os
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
from nceval import bdj, checkrun, front_k, heartbeat, launch, levers  # noqa: E402

DATA = Path(os.environ.get("NC_DATA_ROOT", Path.home() / "nanocodec-data"))
BENCH = DATA / "bench"
SET = REPO / "eval" / "clipset" / "fast-front.json"
CALIBRATION = REPO / "eval" / "configs" / "fastfront-calibration.json"
HOME = BENCH / "fastfront"
RUNS, RESULTS, CACHE = HOME / "runs", HOME / "results", HOME / "history-cache"
SERIES = devscreen.SERIES
#: The references when --against is not given: 11-25 and 0.9.0 (the 11-28 history day).
DEFAULT_AGAINST = ("93af58229", "042fd9eb1")
#: The history build --calibrate times beside the new one (0.9.0).
CALIBRATION_BUILD = "042fd9eb1"
#: A preset's call: |score| at or past this (percentage points of J at the rung's k) is a move.
#: The validation's noise floor (`validate`): history moves this small are not called.
CALL_THRESHOLD = 0.5
FORWARD, BACK, NEUTRAL = "FORWARD", "BACK", "neutral"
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
#: Expected spend: box-hours over the history's CPU-hours (references, canaries, set-up) and
#: the pools' spot prices (devpool.BOX_BUDGET_USD's comment), USD per box-hour.
BOX_OVERHEAD = 1.3
BOX_USD_PER_HOUR = {"c8i": 0.106, "c8g": 0.125}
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
    """A stored history build on one chip, every fast-subset clip (`validate` reads them all),
    through the benchmark report's checks (V23, V6)."""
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


def kinds_of(clip: str, subset: dict | None) -> tuple[str, ...]:
    """The windows read on a clip: the subset's (its long clips all three, the rest the short
    window), or every window the history has (`subset` None: the full history)."""
    if subset is None:
        return KINDS
    return KINDS if clip in subset["long_clips"] else (SHORT,)


def clip_pairs(a: dict, b: dict, family: str, clips: list[str], subset: dict | None,
               factor_a: float = 1.0, factor_b: float = 1.0) -> dict[str, tuple[float, float]]:
    """{clip: (dJ log, dCPU log)} of build `a` against build `b` (CPU scaled by each side's
    machine factor) over the clips where both have a BD and a timed encode in common."""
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
            out[clip] = (float(np.mean(logs)), math.log(
                sum(ca[k][0] for k in common) * factor_a / (sum(cb[k][0] for k in common)
                                                            * factor_b)))
    return out


def pct(log_ratio: float) -> float:
    return 100 * math.expm1(log_ratio)


def family_k(family: str) -> float:
    codec, preset = family.removeprefix(report.OURS_PREFIX).split("@")
    return front_k.resolve(codec, preset, None)[0]


def preset_row(pairs: dict[str, tuple[float, float]], family: str) -> dict:
    j = float(np.mean([v[0] for v in pairs.values()]))
    t = float(np.mean([v[1] for v in pairs.values()]))
    k = family_k(family)
    score = pct(j) + k * pct(t)
    call = FORWARD if score <= -CALL_THRESHOLD else BACK if score >= CALL_THRESHOLD else NEUTRAL
    return {"clips": len(pairs), "dj_pct": pct(j), "dcpu_pct": pct(t), "k": k, "score": score,
            "call": call}


def front_points(build: dict, zero: dict, families: list[str], clips: list[str],
                 subset: dict | None, factor: float) -> dict[str, dict[str, tuple[float, float]]]:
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
                speed = sum(px for _, px in timed) / (sum(c for c, _ in timed) * factor) / 1e6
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
            subset: dict | None, factor_a: float, factor_b: float) -> dict:
    """One build against one reference on one chip: the preset rows, the per-codec mean
    scores and the front gaps."""
    rows = {}
    for family in families:
        pairs = clip_pairs(a, b, family, clips, subset, factor_a, factor_b)
        if pairs:
            rows[family] = preset_row(pairs, family)
    codecs = sorted({codec_of(f) for f in rows})
    mean_scores = {c: float(np.mean([r["score"] for f, r in rows.items() if codec_of(f) == c]))
                   for c in codecs}
    fa = front_points(a, zero, families, clips, subset, factor_a)
    fb = front_points(b, zero, families, clips, subset, factor_b)
    return {"presets": rows, "mean_score": mean_scores,
            "mean_score_all": float(np.mean(list(mean_scores.values()))) if mean_scores else None,
            "fronts": gaps(fa, fb, families, clips)}


# --- measuring a new build ----------------------------------------------------------------

def template_jobs(series: str, subset: dict, codecs: list[str] | None) -> list[dict]:
    """The subset's jobs of the template history day (its benchmark conditions), with each
    job's history CPU as its expected seconds (the queue hands out the longest first)."""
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
        if job["frames"] > int(SHORT) and job["input"] not in longs:
            raise SystemExit(f"{job['id']}: a long encode on a short clip of the subset")
        if single and job["input"] not in longs:
            continue
        encode = f"{SINGLE_KEY if single else 'key'}{job['frames']}"
        expected = stored.get((family, job["input"]), {}).get((encode, job["rung"]))
        jobs.append({**{k: v for k, v in job.items() if not k.startswith("history_")},
                     "base_family": family, "single_key": single,
                     "expected_s": expected[0] if expected and expected[0] else 10.0})
    return jobs


def tag_of(key: str) -> str:
    """A measured build's family tag: `<commit12>`, or `<commit12>-at-<settings9>` for a build
    run with another commit's preset values (`settings_params`)."""
    commit, _, settings = key.partition(SETTINGS_SEP)
    return commit[:12] + (f"-at-{settings[:9]}" if settings else "")


def build_jobs(templates: list[dict], builds: dict[str, dict], name: str) -> list[dict]:
    """Each measured build's twin of every template job, family `<base>~<tag>` (`tag_of`; a
    build's `params`, {family: [name=value]}, are added to its jobs' argv). A unit is
    one clip and family's rungs, as many in a row as fill fleet.UNIT_SECONDS of expected work
    (at least one), the builds back to back on one box and core in alternating order along the
    ladder (A B, B A, ...). Whole clip-and-family units held up to 8 slow 600-frame encodes on
    one box (2026-11-29 pipe-clean: its last units set the wall, ~12 min each); one-job units
    spent most of a box's time on the hand-outs (the next run: ~3 jobs a minute a box)."""
    order = sorted(builds)
    jobs, rung_index, filling = [], {}, {}
    for t in templates:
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
            job = {k: v for k, v in t.items() if k not in ("base_family", "single_key")}
            argv = devscreen.with_params([f"{{BIN}}/nanocodec-{build['commit'][:12]}",
                                          *t["argv"][1:]],
                                         build.get("params", {}).get(t["base_family"], []))
            jobs.append({**job, "family": family,
                         "id": f"{name}/{family}|{t['input']}|cbr{t['rung']}", "argv": argv,
                         "binary_source": str(build["binary"]),
                         "binary_sha256": fleet.sha256(build["binary"]),
                         "unit": unit, "unit_order": len(order) * index + position})
    return jobs


#: Each run's builds, {tag: key}, written beside its jobs (`collect` reads it).
BUILDS_FILE = "builds.json"


def make_run(name: str, series: str, jobs: list[dict], clips_from: Path,
             keys: list[str]) -> Path:
    run = RUNS / f"{name}-{series}"
    (run / "stage" / "clips").mkdir(parents=True)
    (run / "series" / series).mkdir(parents=True)
    (run / "jobs.json").write_text(json.dumps(jobs, indent=0) + "\n")
    (run / BUILDS_FILE).write_text(json.dumps({tag_of(k): k for k in keys}, indent=1) + "\n")
    for clip in sorted({j["input"] for j in jobs}):
        (run / "stage" / "clips" / f"{clip}.yuv.zst").symlink_to(
            (clips_from / f"{clip}.yuv.zst").resolve())
    return run


def plan_cost(jobs_by_series: dict[str, list[dict]]) -> tuple[float, float]:
    """(expected minutes, expected USD): the history CPU of the jobs on boxes at the pools'
    prices, the wall as the pools' auto size codes them (devpool: 10 min of work per box)."""
    usd, minutes = 0.0, 0.0
    for series, jobs in jobs_by_series.items():
        box_hours = sum(j["expected_s"] for j in jobs) * BOX_OVERHEAD / 3600
        usd += box_hours * BOX_USD_PER_HOUR[series]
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
        runs[series] = make_run(name, series, jobs_by_series[series], clips_from, list(builds))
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


def run_builds(run: Path) -> dict[str, str]:
    """{tag: build key} of a run (its BUILDS_FILE; a run written before it: its commits)."""
    if (run / BUILDS_FILE).exists():
        return json.loads((run / BUILDS_FILE).read_text())
    commits = {build_cache.canonical(j["argv"][0].rsplit("nanocodec-", 1)[1])
               for j in json.loads((run / "jobs.json").read_text())}
    return {tag_of(c): c for c in commits}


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
        points = devscreen.load_points(run)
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
    model of tools/ci/check_preset_monotone.py, which nc_encoder::presets follows)."""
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
            out[(codec, rung)] = values
    return out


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


# --- calibration --------------------------------------------------------------------------

def calibration() -> dict[str, float]:
    """{series: factor} the measured CPU is multiplied by (1 when none is stored)."""
    if not CALIBRATION.exists():
        return {s: 1.0 for s in SERIES}
    stored = json.loads(CALIBRATION.read_text())
    return {s: stored.get(s, {}).get("factor", 1.0) for s in SERIES}


def calibrate(measured: dict, stored: dict, series: str, families: list[str],
              clips: list[str]) -> dict:
    """The history build's stored CPU over its pool CPU, the geometric mean over every
    (family, clip) both timed, with a bootstrap interval over clips; and how many of its
    streams are the history's own (the conditions are the same when all are)."""
    per_clip: dict[str, list[float]] = {}
    same = total = 0
    for family in families:
        for clip in clips:
            m, h = measured["cpu"].get((family, clip), {}), stored["cpu"].get((family, clip), {})
            common = [k for k in set(m) & set(h) if m[k][0] and h[k][0]]
            for k in common:
                total += 1
                same += m[k][2] == h[k][2]
            if common:
                per_clip.setdefault(clip, []).append(math.log(sum(h[k][0] for k in common)
                                                              / sum(m[k][0] for k in common)))
    names = sorted(per_clip)
    logs = np.array([np.mean(per_clip[c]) for c in names])
    rng = np.random.default_rng(SEED)
    boot = logs[rng.integers(0, len(names), (BOOTSTRAP, len(names)))].mean(axis=1)
    lo, hi = np.exp(np.quantile(boot, [(1 - INTERVAL) / 2, (1 + INTERVAL) / 2]))
    ratio = math.exp(float(logs.mean()))
    return {"measured_ratio": ratio, "interval": [float(lo), float(hi)],
            "factor": 1.0 if lo <= 1.0 <= hi else ratio, "clips": len(names),
            "streams_identical": f"{same} of {total}"}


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
    subset = load_set()
    clips = subset["clips"]
    commit, refs = resolve_builds(a)
    codecs = a.codec or None
    families = sorted(f for f in {j["family"].split("~")[0] for j in json.loads(
        (history_days()[history_of(subset["template_commit"])]["runs"]["c8i"] / "jobs.json")
        .read_text()) if j["family"].startswith(report.OURS_PREFIX)}
        if not codecs or codec_of(f) in codecs)
    # --paired times the stored references on the pools beside the build (their own stored
    # CPU is then only checked against, `history_check`)
    to_measure = [c for c in dict.fromkeys([commit, *refs])
                  if history_of(c) is None or a.paired]
    calibration_build = history_of(CALIBRATION_BUILD) if a.calibrate else None
    measured: dict[str, dict[str, dict]] = {}
    if a.resume:  # a run already submitted (its process gone): collect it, code nothing
        runs = {series: RUNS / f"{a.resume}-{series}" for series in SERIES}
        for series, run in runs.items():
            devpool.adopt(series, run)
        measured = collect(runs, {"boxes": None, "idle_minutes": devpool.IDLE_MINUTES})
    elif to_measure or calibration_build:
        commits = [*to_measure, *filter(None, [calibration_build])]
        gate(len(commits), codecs, a)  # before any build or box
        if a.dry_run:
            return {"status": "dry run"}
        measured = measure(build_specs(commits, a), codecs, a)
    # a stored history build is always read from the history (a calibration's timing of it is
    # used for the factor only), so every run compares against the same reference data
    sides = {c: measured[c] if c in to_measure else {s: history_side(c, s) for s in SERIES}
             for c in dict.fromkeys([commit, *refs])}
    for name in a.against_measured or []:  # an earlier run's builds, measured as this one
        earlier = collect({s: RUNS / f"{name}-{s}" for s in SERIES},
                          {"boxes": None, "idle_minutes": devpool.IDLE_MINUTES})
        for key, by_series in earlier.items():
            sides[key] = by_series
            refs.append(key)
            to_measure.append(key)
    result = {"commit": commit, "against": refs, "codecs": codecs or "all", "clips": clips,
              "date": datetime.datetime.now(datetime.timezone.utc).isoformat(timespec="seconds"),
              "monitor_only": True, "measured": to_measure, "chips": {}}
    if calibration_build:
        result["calibrated"] = {s: calibrate(measured[calibration_build][s],
                                             history_side(calibration_build, s), s, families,
                                             clips) for s in SERIES}
        write_calibration(result["calibrated"], calibration_build)
    if a.paired:  # each stored reference's pool CPU against its stored history CPU
        result["history_check"] = {r: {s: calibrate(measured[r][s], history_side(r, s), s,
                                                     families, clips) for s in SERIES}
                                   for r in refs if history_of(r) and r in measured}
    factors = calibration()
    result["calibration"] = factors
    for series in SERIES:
        zero = zero_line(series)
        factor_of = {c: factors[series] if c in to_measure else 1.0 for c in sides}
        result["chips"][series] = {ref: compare(sides[commit][series], sides[ref][series], zero,
                                                families, clips, subset, factor_of[commit],
                                                factor_of[ref])
                                   for ref in refs if ref != commit}
    return result


def write_calibration(calibrated: dict, build: str) -> None:
    CALIBRATION.write_text(json.dumps({
        "_comment": "The fast front's machine factors (tools/bench/fastfront.py --calibrate): "
                    "a measured CPU-second on the dev pools times this is one on the history's "
                    "machines; 1 when the interval of the measured ratio holds 1.",
        "build": build,
        "date": datetime.date.today().isoformat(),
        **{s: {"factor": v["factor"], "measured_ratio": round(v["measured_ratio"], 4),
               "interval": [round(x, 4) for x in v["interval"]], "clips": v["clips"],
               "streams_identical": v["streams_identical"]} for s, v in calibrated.items()}},
        indent=1) + "\n")


def label(key: str) -> str:
    entry = history_days().get(key)
    return f"{entry['day']} ({key[:9]})" if entry else tag_of(key)


def describe(result: dict) -> str:
    lines = [f"FAST FRONT (a monitor, never an acceptance test) of {result['commit'][:12]} "
             f"against {', '.join(label(r) for r in result['against'])}; codecs: "
             f"{result['codecs']}; {len(result['clips'])} clips; CPU factors "
             f"{result['calibration']}"]
    for series, cal in result.get("calibrated", {}).items():
        lines.append(f"  calibration {series}: history/pool CPU {cal['measured_ratio']:.3f} "
                     f"[{cal['interval'][0]:.3f}, {cal['interval'][1]:.3f}] over {cal['clips']} "
                     f"clips -> factor {cal['factor']:.3f}; streams identical "
                     f"{cal['streams_identical']}")
    for ref, by_series in result.get("history_check", {}).items():
        for series, cal in by_series.items():
            lines.append(f"  history check {label(ref)} {series}: stored/pool CPU "
                         f"{cal['measured_ratio']:.3f} [{cal['interval'][0]:.3f}, "
                         f"{cal['interval'][1]:.3f}] (0.9.0's: the calibration); streams "
                         f"identical {cal['streams_identical']}")
    for series, by_ref in result["chips"].items():
        refs = list(by_ref)
        lines.append(f"\n{series}: score = dJ + k dCPU (%, negative = better); call at "
                     f"+-{CALL_THRESHOLD}")
        lines.append(f"  {'preset':24s}" + "".join(f" | vs {label(r):22s} dJ    dCPU  score call   "
                                                  for r in refs))
        families = sorted({f for r in refs for f in by_ref[r]["presets"]})
        for family in families:
            cells = []
            for r in refs:
                row = by_ref[r]["presets"].get(family)
                cells.append(f" | {row['dj_pct']:+6.2f} {row['dcpu_pct']:+6.1f} "
                             f"{row['score']:+6.2f} {row['call']:8s}" + " " * 18 if row
                             else " | " + "-" * 46)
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


# --- validation: the subset against the full history ---------------------------------------

def validate() -> dict:
    """Every pair of stored history days, per chip and preset: the subset's score against the
    full history's (every fast-subset clip both days have, every window); its correlation, its
    worst error, and its direction calls against the history's significant moves (its
    bootstrap interval over clips excludes 0 and |score| >= CALL_THRESHOLD). Also the
    combined front's gap, subset against full."""
    subset = load_set()
    days = sorted(history_days().items(), key=lambda kv: kv[1]["day"])
    pairs = [(days[i][0], days[j][0]) for i in range(len(days)) for j in range(i + 1, len(days))]
    rows, fronts = [], []
    rng = np.random.default_rng(SEED)
    for series in SERIES:
        zero = zero_line(series)
        sides = {c: history_side(c, series) for c, _ in days}
        for old, new in pairs:
            families = sorted({f for f, _, _ in sides[new]["q"]})
            full_clips = sorted({c for f, c, _ in sides[old]["q"]} & {c for f, c, _ in
                                                                        sides[new]["q"]})
            for family in families:
                full = clip_pairs(sides[new], sides[old], family, full_clips, None)
                part = clip_pairs(sides[new], sides[old], family, subset["clips"], subset)
                if not full or not part:
                    continue
                f_row, p_row = preset_row(full, family), preset_row(part, family)
                s = np.array([100 * v[0] + f_row["k"] * 100 * v[1] for v in full.values()])
                boot = s[rng.integers(0, len(s), (BOOTSTRAP, len(s)))].mean(axis=1)
                lo, hi = np.quantile(boot, [(1 - INTERVAL) / 2, (1 + INTERVAL) / 2])
                rows.append({"series": series, "old": old, "new": new, "family": family,
                             "full": f_row["score"], "subset": p_row["score"],
                             "significant": bool((lo > 0 or hi < 0)
                                                 and abs(f_row["score"]) >= CALL_THRESHOLD)})
            gap_full = front_gap(*[[family_point(v, full_clips) for v in
                                    front_points(sides[c], zero, families, full_clips, None,
                                                 1.0).values()] for c in (new, old)])
            gap_part = front_gap(*[[family_point(v, subset["clips"]) for v in
                                    front_points(sides[c], zero, families, subset["clips"],
                                                 subset, 1.0).values()] for c in (new, old)])
            fronts.append({"series": series, "old": old, "new": new, "full": gap_full,
                           "subset": gap_part})
    full, part = np.array([r["full"] for r in rows]), np.array([r["subset"] for r in rows])
    significant = [r for r in rows if r["significant"]]
    wrong = [r for r in significant if r["subset"] * r["full"] < 0
             and abs(r["subset"]) >= CALL_THRESHOLD]
    missed = [r for r in significant if abs(r["subset"]) < CALL_THRESHOLD]
    return {"rows": rows, "fronts": fronts, "presets": len(rows),
            "correlation": float(np.corrcoef(full, part)[0, 1]),
            "rmse": float(np.sqrt(np.mean((part - full) ** 2))),
            "max_error": float(np.max(np.abs(part - full))),
            "significant": len(significant), "wrong_direction": len(wrong),
            "missed": len(missed)}


def describe_validation(v: dict) -> str:
    lines = [f"subset against the full history over {v['presets']} (chip, day pair, preset) "
             f"scores: correlation {v['correlation']:.3f}, RMSE {v['rmse']:.2f}, worst error "
             f"{v['max_error']:.2f} points; of {v['significant']} significant history moves "
             f"{v['wrong_direction']} called the wrong way and {v['missed']} not called"]
    for f in v["fronts"]:
        lines.append(f"  {f['series']} {f['old'][:9]} -> {f['new'][:9]}: combined front gap "
                     f"full {f['full']:+.2f}, subset {f['subset']:+.2f}")
    return "\n".join(lines)


def main(argv: list[str] | None = None) -> None:
    ap = argparse.ArgumentParser(
        prog="python3 -m nceval.fastfront",
        description="The fast front: a MONITOR of how far a build moved the speed-quality "
                    "front (every codec and preset, both chips) on a small fixed subset of the "
                    "history measurement. Never an acceptance test: no change is adopted on "
                    "it, so its clips never become a tuning set (use nceval.quick).",
        epilog="`validate` checks the subset against the full stored history.")
    ap.add_argument("step", nargs="?", choices=("run", "validate"), default="run")
    ap.add_argument("--commit", default="HEAD", help="the build to judge (default HEAD)")
    ap.add_argument("--against", action="append", metavar="REF",
                    help="a reference build (repeatable; default 11-25 = 93af58229 and 0.9.0 = "
                         "042fd9eb1); a stored history build is read, never coded again")
    ap.add_argument("--codec", action="append", metavar="C",
                    help="only this codec (repeatable; default every codec)")
    ap.add_argument("--calibrate", action="store_true",
                    help=f"also time the history build {CALIBRATION_BUILD} on the pools and "
                         f"store each chip's CPU factor ({CALIBRATION.relative_to(REPO)})")
    ap.add_argument("--settings-of", metavar="REF",
                    help="run --commit's code with REF's preset values (engine and codec "
                         "defaults and preset files) where its build has the parameter: the "
                         "code's own effect against REF")
    ap.add_argument("--settings-fallback", metavar="REF",
                    help="with --settings-of: the values of parameters added since, from this "
                         "commit (one that restored the old values with newer code)")
    ap.add_argument("--paired", action="store_true",
                    help="also time the stored references on the pools, beside the build, and "
                         "compare against those timings (their history CPU is then checked)")
    ap.add_argument("--against-measured", action="append", metavar="RUN",
                    help="also compare against every build of an earlier fast-front run (its "
                         "name under bench/fastfront/runs, without the chip)")
    ap.add_argument("--dry-run", action="store_true", help="plan and price; submit nothing")
    ap.add_argument("--resume", metavar="RUN",
                    help="collect a run already submitted (its name under bench/fastfront/runs, "
                         "without the chip) instead of coding again; give the same --commit, "
                         "--against and --calibrate")
    ap.add_argument("--json", type=Path, help="also write the result here")
    launch.add_arguments(ap)
    a = ap.parse_args(argv)
    if a.step == "validate":
        v = validate()
        print(describe_validation(v))
        if a.json:
            a.json.write_text(json.dumps(v, indent=1) + "\n")
        return
    with heartbeat.current():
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
