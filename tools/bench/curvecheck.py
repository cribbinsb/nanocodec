#!/usr/bin/env python3
"""The curve check: one coded point per clip against the benchmark history's stored RD curves,
a REGRESSION GUARD for the held-out history clips (owner, 2026-12-04: "run one point from a
subset of clips from the actual history set, then you can compute the distance to that curve").

    python3 -m nceval.curvecheck run --commit C [--main M] [--codec h264 ...] [--preset P ...]
        [--baseline DAY|latest|release] [--clips 12 | --all] [--date YYYY-MM-DD]
        [--limit-pct 3] [--no-single-key] [--json OUT] [--dry-run]
    python3 -m nceval.curvecheck replay --day DAY [--main-day DAY] [... the same selection]
    python3 -m nceval.curvecheck calibrate --day DAY [--baseline DAY] [--codec ...]

**A GUARD, NOT A TARGET (CLAUDE.md "Never overfit").** The history clips are held out: the
benchmark reports on them. This tool only says pass or fail and names the worst clips; it is
never used to tune parameters, rank ideas or choose between arms (those stay with
`nceval.quick` on the dev pool). Its clips are drawn afresh each day (`--date`), so no fixed
dozen becomes a set anything is fitted to. Why it exists: the 2026-12-03 history point was 1.6
to 3.4 BD-J points worse on every H.264 preset, carried by three high-motion clips (two drone
flights, an orchestra), from a commit that passed every dev check: the dev screens never held
that content at the benchmark's conditions (600 frames, a key every 150, the held-out clips).

  - **Stored curves:** a baseline day's points of the history series (the benchmark's c8i runs
    `bench/bp4-fasthist-<day>[-fill]-c8i`, read through the benchmark report's own loader,
    windows and rate: tools/bench/report.py): per family, clip and window (the 150-frame view
    and, on the long clips, the 600-frame view with a key every 150; `~k600`, the single-key
    600-frame view), the CBR ladder's points. `--baseline`: a day, `latest` (the last stored
    day), `release` (the last released day, web/results/data/history.json) or, by default,
    BEST_RELEASED_DAY.
  - **One point per clip:** each family codes one rung per clip, with the benchmark's exact
    command for that point (the baseline day's jobs.json; only the binary changes: the record's
    conditions, nceval.fairness.own_conditions, are checked to be the job's). The rung rotates
    across the clips (`rungs`: a seeded offset per day and family, so every rung is coded
    across a family's clips and a clip's rung changes from day to day). Clips: `--clips N` of
    the 30 (default 12), stratified by content class (every class present, the rest by largest
    remainder) and by kind (the long clips in their share), drawn by the day's seed; `--all`
    the 30.
  - **Distance to the curve:** per window and metric, the point's log-rate distance from the
    stored curve at the point's quality: the bitrate change at equal quality, the quantity
    BD-rate integrates. The curve is the metric's rate as a function of quality after the
    benchmark's rules (nceval.bdj.rd_curve: the envelope, rising points), interpolated by the
    same PCHIP nceval's BD-rate uses (nceval.pchip). J is the mean of the three metrics' %
    (PSNR-YUV, VMAF v1, MS-SSIM in dB, as BD-J); a clip's windows are averaged in log (as
    the report's once_per_clip). A point outside the curve's quality range is never
    extrapolated: it is flagged with its direction and a one-sided bound against the curve's
    end point (`metric_distance`).
  - **Verdict:** per clip, worst first; the mean with a 95 % bootstrap interval over clips;
    FAIL when any clip is worse than `--limit-pct` (default 3 %, a per-clip limit: the 12-03
    regression was three clips, not the mean), or provably so (its lower bound). With
    `--main`, main's build codes the same points: candidate minus main per clip separates
    the change from main's own distance to the baseline.
  - **Where:** `run` codes on the build box (pool_ab's coder: `localscreen.py fastloop
    --no-count`, untimed) and scores on this PC's GPU (pool_ab's scorer turn, `fleet.py score`);
    quality needs no timing (our streams are identical across machines), so it costs no money
    beyond the shared build box. `replay` takes the candidate's points from another stored
    history day instead (free, exact: our encodes are deterministic): the acceptance test.
    `calibrate` reads every rung of every clip against the full-curve BD-J of two stored days:
    how well one point tracks the curve.
"""

from __future__ import annotations

import argparse
import datetime
import hashlib
import json
import math
import re
import shutil
import sys
import time
from collections import defaultdict
from pathlib import Path

import numpy as np

HERE = Path(__file__).resolve().parent
REPO = HERE.parents[1]
sys.path.insert(0, str(HERE))
sys.path.insert(0, str(REPO / "eval"))
sys.path.insert(0, str(REPO / "tools" / "dev"))
import report  # noqa: E402
from nceval import bdj, fairness  # noqa: E402
from nceval.pchip import Pchip  # noqa: E402

DATA = Path.home() / "nanocodec-data"
BENCH = DATA / "bench"
SUBSET = REPO / "eval" / "clipset" / "fast-subset.json"
RELEASES = REPO / "web" / "results" / "data" / "history.json"
#: The history series' runs of one chip (quality is the same on both: our streams are identical).
HISTORY_GLOB = "bp4-fasthist-*c8i"
SERIES = "c8i"
#: The default baseline (owner, 2026-12-04): the best released day; 0.11.0 for H.264.
BEST_RELEASED_DAY = "2026-12-01"
#: The default subset and the per-clip limit (J %, worse than the curve).
DEFAULT_CLIPS = 12
LIMIT_PCT = 3.0
#: The window kinds: keyed every 150 frames, and the single-key 600-frame encode.
KEYED, SINGLE_KEY = "key", "k600"
LONG_FRAMES = 600
#: How far past a curve's end a point's distance is still read, on the end chord, as a
#: fraction of the end interval's quality width (`metric_distance`).
EXTRAPOLATE_SPAN = 1.0
BOOTSTRAP, INTERVAL, SEED = 2000, report.INTERVAL, report.BOOTSTRAP_SEED
#: The runs: the agents' swept scratch; the box's store of the history clips (whole clips).
ROOT = DATA / "scratch" / "curvecheck"
SCORE_INDEX = DATA / "cache" / "curvecheck-score-index"
BOX_STORE = "nanocodec-data/work/curvecheck/clips"
#: Box minutes per 1,000 encodes of 150 frames (pool_ab's measurement); a 600-frame encode
#: counts four.
BOX_MINUTES_PER_1000 = {"veryfast": 1.0, "faster": 1.5, "fast": 2.0, "medium": 2.5,
                        "slow": 3.5, "slower": 5.0, "veryslow": 7.0}
JUSTIFY = ("curvecheck: one point per held-out history clip against the stored curves, the "
           "regression guard before a stream-changing landing (quality only, untimed)")
#: The commit a history day's jobs record.
FAMILY_RE = re.compile(r"^(nanocodec-[a-z0-9]+@[a-z]+)~([^~]+)(~k600)?$")


# --- the history ---------------------------------------------------------------------------

def day_runs(day: str) -> list[Path]:
    """The history runs holding `day`'s families (a day's own run and its fill runs)."""
    out = []
    for run in sorted(BENCH.glob(HISTORY_GLOB)):
        jobs = run / "jobs.json"
        if jobs.exists() and f"~{day}".encode() in jobs.read_bytes():
            out.append(run)
    return out


def stored_days() -> list[str]:
    days = set()
    for run in BENCH.glob(HISTORY_GLOB):
        days.update(re.findall(rb'"history_day": "(\d{4}-\d\d-\d\d)"', (run / "jobs.json")
                               .read_bytes()) if (run / "jobs.json").exists() else [])
    return sorted(d.decode() for d in days)


def released_days() -> dict[str, str]:
    """{day: release} of the stored days whose commit was released (the results pages'
    captions: "Release X, the PGO build of <commit>")."""
    commits = dict(re.findall(r"Release ([0-9.]+), the PGO build of ([0-9a-f]+)",
                              RELEASES.read_text()))
    out = {}
    for day in stored_days():
        commit = day_commit(day)
        for version, prefix in commits.items():
            if commit and commit.startswith(prefix):
                out[day] = version
    return out


def day_commit(day: str) -> str | None:
    for run in day_runs(day):
        for job in json.loads((run / "jobs.json").read_text()):
            if job.get("history_day") == day:
                return job.get("history_commit")
    return None


def resolve_baseline(name: str) -> str:
    if name == "latest":
        return stored_days()[-1]
    if name == "release":
        return sorted(released_days())[-1]
    return name


def day_jobs(day: str, codecs: list[str] | None = None) -> list[tuple[Path, dict]]:
    """(run, job) of our families of `day`, a later run's job replacing an earlier one's."""
    out: dict[str, tuple[Path, dict]] = {}
    for run in day_runs(day):
        for job in json.loads((run / "jobs.json").read_text()):
            m = FAMILY_RE.match(job["family"])
            if not m or m.group(2) != day:
                continue
            if codecs and job["codec"] not in codecs:
                continue
            out[job["id"]] = (run, job)
    return list(out.values())


def day_points(day: str, codecs: list[str] | None = None) -> dict[str, dict]:
    """{job id: point} of `day`'s scored points (the report's loader, no timing checks)."""
    by_run: dict[Path, dict[str, dict]] = defaultdict(dict)
    for run, job in day_jobs(day, codecs):
        by_run[run][job["id"]] = job
    points: dict[str, dict] = {}
    for run, jobs in by_run.items():
        for series_points in report.load_series(run, jobs, check_speed=False).values():
            points.update(series_points)
    return points


def views(points: dict[str, dict]) -> dict[tuple[str, str, str, int], list[dict]]:
    """{(family, kind, clip, window): points by rate}, `family` as `nanocodec-<codec>@<preset>`
    whatever the points' tag. The single-key encode's 150-frame prefix is left out: the
    150-frame view is the keyed encode's."""
    test, _ = report.curves(report.with_windows(dict(points)))
    out = {}
    for family, clips in test.items():
        m = FAMILY_RE.match(family)
        if not m:
            continue
        kind = SINGLE_KEY if m.group(3) else KEYED
        for windowed, curve in clips.items():
            window = curve[0].get("window", curve[0]["frames"])
            if kind == SINGLE_KEY and window != LONG_FRAMES:
                continue
            out[(m.group(1), kind, report.base_clip(windowed), int(window))] = curve
    return out


# --- the distance to a curve ---------------------------------------------------------------

def metric_distance(curve: list[dict], point: dict, metric: str) -> dict:
    """The point's distance (%) from the stored curve on `metric`: its rate over the curve's
    rate at its quality, less one; negative is better.

    Outside the curve's quality range nothing is extrapolated silently. Up to EXTRAPOLATE_SPAN
    of the end interval's quality width beyond an end, the end chord (the straight line in
    quality and log rate through the two end points) is extended, and `range` says
    "extrapolated": a ladder's end rung lies at the curve's end by construction, so a change
    of a few % moves half the end-rung points just outside it (2026-12-04 calibration). Further
    out, no distance: `range` says which side and `bound` is the one-sided bound the curve's
    monotone rise gives (below the range: the curve's rate there is under its lowest point's,
    so the distance is AT LEAST rate / lowest rate - 1; above: AT MOST rate / highest - 1)."""
    rates, quality = bdj.rd_curve(report.bdj_curve(curve), metric, report.ENVELOPE, "baseline")
    q = bdj.QUALITY.get(metric, lambda x: x)(report.RAW[metric](point["pooled"]))
    rate = point["kbps_coded"]
    logs = [math.log10(r) for r in rates]
    flag = None
    if q < quality[0] or q > quality[-1]:
        low = q < quality[0]
        i, j = (0, 1) if low else (-2, -1)
        width = quality[j] - quality[i]
        beyond = (quality[0] - q) if low else (q - quality[-1])
        if beyond > EXTRAPOLATE_SPAN * width:
            end = rates[0] if low else rates[-1]
            return {"pct": None, "range": "below" if low else "above",
                    "bound": 100 * (rate / end - 1)}
        at = logs[i] + (q - quality[i]) * (logs[j] - logs[i]) / width
        flag = "extrapolated"
    else:
        at = float(Pchip(quality, logs)([q])[0])
    return {"pct": 100 * (10 ** (math.log10(rate) - at) - 1), "range": flag, "bound": None}


def window_distance(curve: list[dict], point: dict) -> dict:
    """The three metrics' distances and J (their mean %), with J's bounds: `low`, a lower bound
    (None when a metric lies above its range), `high`, an upper bound (None when one lies
    below). In range on every metric, low = high = J."""
    try:
        metrics = {m: metric_distance(curve, point, m) for m in bdj.METRICS}
    except bdj.NoBd as why:
        return {"j": None, "low": None, "high": None, "refused": str(why), "metrics": {}}
    lows = [d["pct"] if d["pct"] is not None else d["bound"] if d["range"] == "below" else None
            for d in metrics.values()]
    highs = [d["pct"] if d["pct"] is not None else d["bound"] if d["range"] == "above"
             else None for d in metrics.values()]
    inside = all(d["pct"] is not None for d in metrics.values())
    return {"j": float(np.mean(lows)) if inside else None,
            "extrapolated": any(d["range"] == "extrapolated" for d in metrics.values()),
            "low": None if None in lows else float(np.mean(lows)),
            "high": None if None in highs else float(np.mean(highs)),
            "metrics": metrics, "rung": point.get("rung")}


def log_mean(values: list[float]) -> float:
    """The mean of % changes taken in log (the report averages a clip's windows so)."""
    return 100 * math.expm1(float(np.mean([math.log1p(v / 100) for v in values])))


def clip_distance(windows: dict[int, dict]) -> dict:
    """A clip's J over its windows (in log); out of range in any window: no J, the bounds."""
    def combine(key: str) -> float | None:
        values = [w[key] for w in windows.values()]
        return None if not values or None in values else log_mean(values)
    return {"j": combine("j"), "low": combine("low"), "high": combine("high"),
            "extrapolated": any(w.get("extrapolated") for w in windows.values()),
            "windows": windows}


def over_limit(clip: dict, limit: float) -> bool:
    """Worse than the per-clip limit: its J, or provably (its lower bound) when out of range."""
    value = clip["j"] if clip["j"] is not None else clip["low"]
    return value is not None and value > limit


def bootstrap(values: list[float]) -> tuple[float, float, float]:
    """(mean, low, high): the mean and its 95 % bootstrap interval over clips."""
    a = np.asarray(values, dtype=float)
    if not a.size:
        return math.nan, math.nan, math.nan
    means = a[np.random.default_rng(SEED).integers(0, a.size, (BOOTSTRAP, a.size))].mean(axis=1)
    lo, hi = np.quantile(means, [(1 - INTERVAL) / 2, (1 + INTERVAL) / 2])
    return float(a.mean()), float(lo), float(hi)


# --- the draw ------------------------------------------------------------------------------

def seeded(*parts: str) -> int:
    return int(hashlib.sha256("|".join(parts).encode()).hexdigest()[:12], 16)


def allocate(sizes: dict[str, int], n: int) -> dict[str, int]:
    """Clips per class: one each (while n allows), the rest in proportion by largest
    remainder, never more than a class holds."""
    classes = sorted(sizes)
    take = {c: 0 for c in classes}
    for c in sorted(classes, key=lambda c: -sizes[c])[:n]:
        take[c] = 1
    left = n - sum(take.values())
    while left > 0:
        total = sum(sizes.values())
        want = {c: n * sizes[c] / total - take[c] for c in classes if take[c] < sizes[c]}
        if not want:
            break
        best = max(want, key=lambda c: (want[c], sizes[c], c))
        take[best] += 1
        left -= 1
    return take


def pick_clips(clips: dict[str, dict], n: int, date: str) -> list[str]:
    """`n` clips stratified by class (`allocate`) and kind: within a class, long and short
    clips alternate, starting with the kind the draw holds less of against its share; each
    list in the day's seeded order."""
    if n >= len(clips):
        return sorted(clips)
    by_class: dict[str, list[str]] = defaultdict(list)
    for name, c in clips.items():
        by_class[c["class"]].append(name)
    share = sum(c["long"] for c in clips.values()) / len(clips)
    picked: list[str] = []
    for cls, count in sorted(allocate({k: len(v) for k, v in by_class.items()}, n).items()):
        order = sorted(by_class[cls], key=lambda x: seeded(date, x))
        longs = [x for x in order if clips[x]["long"]]
        shorts = [x for x in order if not clips[x]["long"]]
        for _ in range(count):
            have = sum(clips[x]["long"] for x in picked)
            want_long = have < share * (len(picked) + 1)
            first, second = (longs, shorts) if want_long else (shorts, longs)
            picked.append((first or second).pop(0))
    return sorted(picked)


def rungs(clips: list[str], available: dict[str, list[int]], date: str,
          family: str) -> dict[str, int]:
    """One rung per clip: the ladder rotated along the clips in the day's seeded order from a
    seeded offset, so a family codes every rung across its clips; a clip without that rung
    takes the nearest it has."""
    ladder = sorted({r for rs in available.values() for r in rs})
    order = sorted(clips, key=lambda c: seeded(date, family, c))
    offset = seeded(date, family) % len(ladder)
    out = {}
    for i, clip in enumerate(order):
        want = ladder[(offset + i) % len(ladder)]
        out[clip] = min(available[clip], key=lambda r: (abs(r - want), r))
    return out


# --- the check -----------------------------------------------------------------------------

def subset_clips(baseline_views: dict) -> dict[str, dict]:
    """{clip: {"class", "long"}} of the fast subset."""
    longs = {k[2] for k in baseline_views if k[3] == LONG_FRAMES}
    return {c["name"]: {"class": c["class"], "long": c["name"] in longs}
            for c in json.loads(SUBSET.read_text())["clips"]}


def plan(baseline_views: dict, a) -> dict[tuple[str, str], dict[str, int]]:
    """{(family, kind): {clip: rung}} of the families selected."""
    clips = subset_clips(baseline_views)
    chosen = pick_clips(clips, len(clips) if a.all else a.clips, a.date)
    available: dict[tuple[str, str], dict[str, set]] = defaultdict(lambda: defaultdict(set))
    for (family, kind, clip, _window), curve in baseline_views.items():
        if clip in chosen and (a.single_key or kind == KEYED) and selected(family, a):
            available[(family, kind)][clip].update(p["rung"] for p in curve)
    return {key: rungs(sorted(by_clip), {c: sorted(r) for c, r in by_clip.items()}, a.date,
                       f"{key[0]}{key[1]}")
            for key, by_clip in sorted(available.items())}


def selected(family: str, a) -> bool:
    codec, preset = family.removeprefix(report.OURS_PREFIX).split("@")
    return (not a.codec or codec in a.codec) and (not a.preset or preset in a.preset)


def judge(baseline_views: dict, candidate_views: dict, picks: dict, limit: float,
          main_views: dict | None = None) -> dict:
    """Per family: each clip's distance (and main's, with the paired difference), the mean and
    its interval, and the clips over the limit."""
    out = {}
    for (family, kind), by_clip in picks.items():
        rows = {}
        for clip, rung in by_clip.items():
            row = {"rung": rung}
            for side, side_views in (("cand", candidate_views), ("main", main_views)):
                if side_views is None:
                    continue
                windows = {}
                for (f, k, c, window), curve in baseline_views.items():
                    if (f, k, c) != (family, kind, clip):
                        continue
                    point = next((p for p in side_views.get((family, kind, clip, window), [])
                                  if p["rung"] == rung), None)
                    windows[window] = window_distance(curve, point) if point else \
                        {"j": None, "low": None, "high": None, "missing": True, "metrics": {}}
                row[side] = clip_distance(windows)
            if main_views is not None and row["cand"]["j"] is not None \
                    and row["main"]["j"] is not None:
                row["paired"] = row["cand"]["j"] - row["main"]["j"]
            rows[clip] = row
        values = [r["cand"]["j"] for r in rows.values() if r["cand"]["j"] is not None]
        mean, lo, hi = bootstrap(values)
        over = sorted((c for c, r in rows.items() if over_limit(r["cand"], limit)),
                      key=lambda c: -(rows[c]["cand"]["j"] if rows[c]["cand"]["j"] is not None
                                      else rows[c]["cand"]["low"]))
        paired = [r["paired"] for r in rows.values() if "paired" in r]
        out[f"{family}{'~k600' if kind == SINGLE_KEY else ''}"] = {
            "clips": rows, "mean": mean, "low": lo, "high": hi, "judged": len(values),
            "out_of_range": sorted(c for c, r in rows.items() if r["cand"]["j"] is None),
            "over_limit": over, "verdict": "FAIL" if over else "pass",
            "paired_mean": bootstrap(paired) if paired else None}
    return out


def describe(result: dict, limit: float) -> str:
    lines = [f"curve check: {result['candidate']} against the {result['baseline']} curves "
             f"(draw {result['date']}, {result['clips']} clips, per-clip limit +{limit:g} % J)"]
    for family, f in result["families"].items():
        lines.append(f"\n{family}: {f['verdict']}  mean {f['mean']:+.2f} % "
                     f"[{f['low']:+.2f}, {f['high']:+.2f}] over {f['judged']} clips"
                     + (f"; over the limit: {', '.join(f['over_limit'])}" if f["over_limit"]
                        else "")
                     + (f"; out of range: {len(f['out_of_range'])}" if f["out_of_range"]
                        else ""))
        if f["paired_mean"]:
            m, lo, hi = f["paired_mean"]
            lines.append(f"  candidate - main at the same points: {m:+.2f} % [{lo:+.2f}, "
                         f"{hi:+.2f}]")
        def key(c):
            r = f["clips"][c]["cand"]
            return -(r["j"] if r["j"] is not None else (r["low"] if r["low"] is not None
                                                         else -math.inf))
        for clip in sorted(f["clips"], key=key):
            r = f["clips"][clip]
            c = r["cand"]
            text = f"{c['j']:+7.2f}" if c["j"] is not None else \
                (f"  >={c['low']:+.2f}" if c["low"] is not None else
                 f"  <={c['high']:+.2f}" if c["high"] is not None else "    n/a")
            extra = f"  main {r['main']['j']:+.2f}" if "main" in r and r["main"]["j"] is not None \
                else ""
            extra += f"  paired {r['paired']:+.2f}" if "paired" in r else ""
            extra += "  (end chord)" if c.get("extrapolated") else ""
            lines.append(f"  {text} %  cbr{r['rung']:<5} {clip}{extra}")
    return "\n".join(lines)


# --- replay and calibration (stored days: free) --------------------------------------------

def replay(a) -> dict:
    baseline = resolve_baseline(a.baseline)
    base_views = views(day_points(baseline, a.codec))
    picks = plan(base_views, a)
    cand = views(day_points(a.day, a.codec))
    main = views(day_points(a.main_day, a.codec)) if a.main_day else None
    return {"candidate": f"history {a.day}", "baseline": baseline, "date": a.date,
            "clips": len({c for p in picks.values() for c in p}),
            "families": judge(base_views, cand, picks, a.limit_pct, main)}


def full_bd(base: dict, cand: dict, family: str, kind: str, clip: str) -> float | None:
    """The clip's BD-J (%) of `cand`'s whole curve against `base`'s, its windows in log."""
    values = []
    for (f, k, c, window), curve in base.items():
        if (f, k, c) != (family, kind, clip) or (f, k, c, window) not in cand:
            continue
        value = bdj.bd_j(report.bdj_curve(cand[(f, k, c, window)]), report.bdj_curve(curve),
                         report.ENVELOPE)
        if value is None:
            return None
        values.append(value)
    return log_mean(values) if values else None


def calibrate(a) -> dict:
    """Every rung of every clip of `--day` against the `--baseline` curves, beside the full
    curves' BD-J: the error of one point (one point minus the BD-J), per family and overall,
    and the spread of a `--clips`-clip draw's mean error over many draws."""
    baseline = resolve_baseline(a.baseline)
    base, cand = views(day_points(baseline, a.codec)), views(day_points(a.day, a.codec))
    families = sorted({(f, k) for f, k, _c, _w in base
                       if (a.single_key or k == KEYED) and selected(f, a)})
    out, errors_all = {}, []
    for family, kind in families:
        clips = sorted({c for f, k, c, _w in base if (f, k) == (family, kind)})
        rows = {}
        for clip in clips:
            truth = full_bd(base, cand, family, kind, clip)
            ladder = sorted({p["rung"] for (f, k, c, _w), curve in base.items()
                             if (f, k, c) == (family, kind, clip) for p in curve})
            one = {}
            for rung in ladder:
                windows = {}
                for (f, k, c, window), curve in base.items():
                    if (f, k, c) != (family, kind, clip):
                        continue
                    point = next((p for p in cand.get((f, k, c, window), [])
                                  if p["rung"] == rung), None)
                    if point:
                        windows[window] = window_distance(curve, point)
                one[rung] = clip_distance(windows)["j"]
            rows[clip] = {"bd_j": truth, "one_point": one}
        errors = [v - r["bd_j"] for r in rows.values() if r["bd_j"] is not None
                  for v in r["one_point"].values() if v is not None]
        errors_all += errors
        name = f"{family}{'~k600' if kind == SINGLE_KEY else ''}"
        out[name] = {"clips": rows, "error_mean": float(np.mean(errors)) if errors else None,
                     "error_sd": float(np.std(errors, ddof=1)) if len(errors) > 1 else None,
                     "points": len(errors), "draw_sd": draw_spread(rows, a.clips)}
    return {"day": a.day, "baseline": baseline, "families": out,
            "error_mean": float(np.mean(errors_all)) if errors_all else None,
            "error_sd": float(np.std(errors_all, ddof=1)) if len(errors_all) > 1 else None,
            "points": len(errors_all)}


def draw_spread(rows: dict, n: int, draws: int = 500) -> dict | None:
    """Over `draws` random draws of `n` clips, each with a random rung: the sd of the draw's
    mean one-point J minus the same clips' mean BD-J (the guard's mean error), and the sd of
    the mean one-point J itself."""
    usable = {c: r for c, r in rows.items() if r["bd_j"] is not None
              and any(v is not None for v in r["one_point"].values())}
    if len(usable) < n:
        return None
    rng = np.random.default_rng(SEED)
    names = sorted(usable)
    errs, means = [], []
    for _ in range(draws):
        chosen = rng.choice(names, n, replace=False)
        ones = []
        for c in chosen:
            values = [v for v in usable[c]["one_point"].values() if v is not None]
            ones.append(values[rng.integers(len(values))])
        means.append(float(np.mean(ones)))
        errs.append(means[-1] - float(np.mean([usable[c]["bd_j"] for c in chosen])))
    return {"mean_error_sd": float(np.std(errs)), "mean_sd": float(np.std(means))}


def describe_calibration(result: dict) -> str:
    lines = [f"calibration: one point of {result['day']} against the {result['baseline']} "
             f"curves, every rung of every clip, against the full-curve BD-J"]
    for name, f in result["families"].items():
        spread = f["draw_sd"] or {}
        lines.append(f"  {name}: {f['points']} points, one point - BD-J mean "
                     f"{f['error_mean'] if f['error_mean'] is not None else math.nan:+.2f}, "
                     f"sd {f['error_sd'] if f['error_sd'] is not None else math.nan:.2f}; "
                     f"draw mean error sd {spread.get('mean_error_sd', math.nan):.2f}")
    lines.append(f"  all: {result['points']} points, mean "
                 f"{result['error_mean'] if result['error_mean'] is not None else math.nan:+.2f}"
                 f", sd {result['error_sd'] if result['error_sd'] is not None else math.nan:.2f}")
    return "\n".join(lines)


# --- run: a build coded on the box ---------------------------------------------------------

def check_conditions(job: dict) -> None:
    """The job's command carries the benchmark record's conditions for our encoder."""
    want = [x.replace("{KBPS}", str(job["kbps"])) for x in fairness.own_conditions("cbr")]
    argv = job["argv"]
    start = argv.index("--buffer-ms")
    if argv[start:start + len(want)] != want:
        raise SystemExit(f"{job['id']}: its command's conditions differ from the benchmark "
                         f"record's ({argv[start:start + len(want)]} against {want})")


def make_run(name: str, baseline: str, picks: dict, builds: dict[str, Path]) -> Path:
    """The run directory pool_ab's coder and scorer take: the picked jobs of the baseline day,
    each build's twin (family `<family>~<tag>`), binaries in the run, clips linked."""
    import pool_ab
    import localscreen
    run = ROOT / name
    (run / "stage" / "clips").mkdir(parents=True)
    (run / "series" / localscreen.SERIES).mkdir(parents=True)
    (run / "bin").mkdir()
    templates = {}
    for run_dir, job in day_jobs(baseline):
        m = FAMILY_RE.match(job["family"])
        kind = SINGLE_KEY if m.group(3) else KEYED
        templates[(m.group(1), kind, job["input"], job["rung"])] = (run_dir, job)
    jobs = []
    for tag, binary in builds.items():
        named = f"nanocodec-{tag}"
        shutil.copy2(binary, run / "bin" / named)
        for (family, kind), by_clip in picks.items():
            for clip, rung in by_clip.items():
                run_dir, job = templates[(family, kind, clip, rung)]
                check_conditions(job)
                fam = f"{family}~{tag}" + (report.SINGLE_KEY_SUFFIX if kind == SINGLE_KEY
                                           else "")
                jobs.append({**{k: v for k, v in job.items() if not k.startswith("history_")},
                             "family": fam, "id": f"{name}/{fam}|{clip}|cbr{rung}",
                             "argv": [f"{{BIN}}/{named}", *job["argv"][1:]],
                             "binary_source": str(run / "bin" / named),
                             "binary_sha256": pool_ab.devscreen.fleet.sha256(run / "bin" / named),
                             "unit": clip, "unit_order": len(jobs),
                             "baseline_id": job["id"], "baseline_run": str(run_dir)})
                link = run / "stage" / "clips" / f"{clip}.yuv.zst"
                if not link.exists():
                    link.symlink_to((run_dir / "stage" / "clips" / f"{clip}.yuv.zst").resolve())
    (run / "jobs.json").write_text(json.dumps(jobs, indent=0) + "\n")
    return run


def box_minutes(picks: dict, builds: int) -> float:
    total = 0.0
    for (family, _kind), by_clip in picks.items():
        preset = family.split("@")[1]
        total += BOX_MINUTES_PER_1000.get(preset, 3.0) * len(by_clip) * 4 / 1000
    return total * builds


def stream_identity(run: Path) -> dict:
    """Of the run's streams, how many equal the baseline day's stream of the same point (the
    builds that coded that day: the commands reproduce the history)."""
    import localscreen
    jobs = {j["id"]: j for j in json.loads((run / "jobs.json").read_text())}
    coded = {r["id"]: r["stream_sha256"] for r in localscreen.read_records(
        run / "series" / localscreen.SERIES / "encodes.jsonl") if "stream_sha256" in r}
    history: dict[str, str] = {}
    for base_run in {j["baseline_run"] for j in jobs.values()}:
        for r in report.read_jsonl(Path(base_run) / "series" / SERIES / "encodes.jsonl"):
            if "stream_sha256" in r and "id" in r:
                history[r["id"]] = r["stream_sha256"]
    same = [i for i, sha in coded.items() if history.get(jobs[i]["baseline_id"]) == sha]
    return {"coded": len(coded), "identical": len(same),
            "different": sorted(i for i in coded if i not in same)}


def run(a) -> dict:
    import build_cache
    import devscreen
    import pool_ab
    baseline = resolve_baseline(a.baseline)
    base_views = views(day_points(baseline, a.codec))
    picks = plan(base_views, a)
    builds = {"cand": build_cache.binary_arg(a.commit)}
    if a.main:
        builds["main"] = build_cache.binary_arg(a.main)
    encodes = sum(len(p) for p in picks.values()) * len(builds)
    minutes = box_minutes(picks, len(builds))
    print(f"plan: {encodes} encodes on the build box (~{minutes:.1f} box-min of work, "
          f"untimed), scored on this PC's GPU (~{encodes * pool_ab.SCORE_S_PER_STREAM / 60:.0f}"
          f" min); $0 beyond the shared build box", flush=True)
    if a.dry_run:
        return {"plan": {f"{f}|{k}": p for (f, k), p in picks.items()}}
    name = a.name or time.strftime(f"%Y%m%d-%H%M%S-{Path(a.commit).name[:12]}")
    run_dir = ROOT / name
    if not (run_dir / "jobs.json").exists():  # a run made before is taken up again
        run_dir = make_run(name, baseline, picks, builds)
    jobs = json.loads((run_dir / "jobs.json").read_text())
    clips = [{"name": j["input"], "width": j["w"], "height": j["h"],
              "frames_available": j["frames"]} for j in {j["input"]: j for j in jobs}.values()]
    pool_ab.encode_on_box(run_dir, clips, LONG_FRAMES, max(10, math.ceil(minutes * 2 + 4)),
                          a.priority, store=BOX_STORE, justify=JUSTIFY)
    pool_ab.score(run_dir, a.priority, env=pool_ab.score_env(ROOT, SCORE_INDEX))
    points = devscreen.load_points(run_dir)
    sides = {tag: views({i: p for i, p in points.items()
                         if FAMILY_RE.match(p["family"]).group(2) == tag}) for tag in builds}
    result = {"candidate": str(a.commit), "main": str(a.main) if a.main else None,
              "baseline": baseline, "date": a.date, "run": str(run_dir),
              "clips": len({c for p in picks.values() for c in p}),
              "streams": stream_identity(run_dir),
              "families": judge(base_views, sides["cand"], picks, a.limit_pct,
                                sides.get("main"))}
    if not a.keep_streams:
        shutil.rmtree(run_dir / "series" / "pc" / "streams", ignore_errors=True)
        shutil.rmtree(run_dir / "bin", ignore_errors=True)
    return result


def main(argv: list[str] | None = None) -> None:
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawTextHelpFormatter)
    sub = p.add_subparsers(dest="command", required=True)
    r = sub.add_parser("run", help="code one point per clip with a build and judge it")
    r.add_argument("--commit", required=True, help="a binary, or a commit (binary_for.sh)")
    r.add_argument("--main", help="main's binary or commit: coded at the same points (paired)")
    r.add_argument("--name")
    r.add_argument("--priority", choices=("landing", "research"), default="landing")
    r.add_argument("--keep-streams", action="store_true")
    r.add_argument("--dry-run", action="store_true", help="print the plan and its size only")
    y = sub.add_parser("replay", help="a stored history day's points as the candidate (free)")
    y.add_argument("--day", required=True)
    y.add_argument("--main-day")
    c = sub.add_parser("calibrate", help="one point against the full-curve BD-J, every rung")
    c.add_argument("--day", required=True)
    for q in (r, y, c):
        q.add_argument("--baseline", default=BEST_RELEASED_DAY,
                       help=f"a day, latest or release (default {BEST_RELEASED_DAY})")
        q.add_argument("--codec", action="append")
        q.add_argument("--preset", action="append")
        q.add_argument("--clips", type=int, default=DEFAULT_CLIPS)
        q.add_argument("--all", action="store_true", help="all 30 clips of the fast subset")
        q.add_argument("--date", default=datetime.datetime.now(datetime.timezone.utc)
                       .strftime("%Y-%m-%d"), help="the draw's seed (default today, UTC)")
        q.add_argument("--limit-pct", type=float, default=LIMIT_PCT)
        q.add_argument("--no-single-key", dest="single_key", action="store_false",
                       help="leave out the single-key (~k600) views")
        q.add_argument("--json", type=Path)
    a = p.parse_args(argv)
    if a.command == "calibrate":
        result = calibrate(a)
        print(describe_calibration(result))
    else:
        result = run(a) if a.command == "run" else replay(a)
        if "families" in result:
            print(describe(result, a.limit_pct))
            if "streams" in result:
                s = result["streams"]
                print(f"\nstreams identical to the baseline day's: {s['identical']} of "
                      f"{s['coded']}")
        else:
            print(json.dumps(result, indent=1))
    if a.json:
        a.json.write_text(json.dumps(result, indent=1, default=float) + "\n")


if __name__ == "__main__":
    main()
