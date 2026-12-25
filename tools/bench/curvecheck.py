#!/usr/bin/env python3
"""The curve check: one coded point per clip against the benchmark history's stored RD curves,
a REGRESSION GUARD for the held-out history clips (owner, 2026-12-04: "run one point from a
subset of clips from the actual history set, then you can compute the distance to that curve").

    python3 -m nceval.curvecheck run --commit C [--main M] [--codec h264 ...] [--preset P ...]
        [--dataset ours|vc1k|ctc|all] [--baseline DAY|latest|release] [--clips 12 | --all]
        [--date YYYY-MM-DD]
        [--limit-pct 4] [--no-single-key] [--name NAME] [--json OUT] [--dry-run]
    python3 -m nceval.curvecheck replay --day DAY [--main-day DAY] [... the same selection]
    python3 -m nceval.curvecheck calibrate --day DAY [--baseline DAY] [--dates 60] [...]

Exit status: 0 PASS, 1 FAIL, 3 INCOMPLETE (no verdict: a planned point, window, family or
build without a judged figure, or an undecided bound), 2 a usage error or an empty selection.

**Three datasets, each reported apart (owner, 2026-12-10).** The results page rates "ours", VC-1K
and AOM-CTC. The check codes held-out clips of each:
  - ours: the 30 fast-subset clips;
  - VC-1K: 14 clips;
  - AOM-CTC: 9 A2 clips.
eval/clipset/heldout-vc1k-ctc.json lists the VC-1K and AOM-CTC clips, and
eval/clipset/heldout_select.py holds the rule. VC-1K and AOM-CTC are coded with the BP-4 run's
own planned jobs. The history series stores no curves for them, so their figure is the paired
candidate-minus-main one alone (`--main` required, no per-clip limit). Per family, the output
and JSON (`datasets`) give each dataset's and all three's paired mean [95 % interval] and the
clips it rests on. `--dataset ours|vc1k|ctc|all` (default all) selects; `--clips N` draws N
of each.

**THE BENCHMARK'S OWN RATED CLIPS.** The window seal seals them whole (nceval.benchwindows), so
no dev tool codes them. The check compares two builds and may stop a change. Nobody iterates
variants against it to find one that passes: that would make it a tuning set. Development
happens on dev-A, confirmation on dev-B (nceval.devsets).

**A GUARD, NOT A TARGET (CLAUDE.md "Never overfit").** The history clips are held out: the
benchmark reports on them. This tool only says pass or fail and names the worst clips; it is
never used to tune parameters, rank ideas or choose between arms (those stay with
`nceval.quick` on the dev pool). Its clips are drawn afresh each day (`--date`), so no fixed
dozen becomes a set anything is fitted to, and every `run` outcome is appended to LEDGER, so a
changed seed or limit never replaces an adverse result. Why it exists: the 2026-12-03 history
point was 1.6 to 3.4 BD-J points worse on every H.264 preset, carried by three high-motion
clips (two drone flights, an orchestra), from a commit that passed every dev check: the dev
screens never held that content at the benchmark's conditions (600 frames, a key every 150).

  - **Stored curves:** a baseline day's points of the history series (the benchmark's c8i runs
    `bench/bp4-fasthist-<day>[-fill]-c8i`, read through the benchmark report's own loader,
    windows and rate: tools/bench/report.py), all of one history commit (checked). Per family,
    clip and window, the CBR ladder's points: the 150-frame view and, on the long clips, the
    600-frame view with a key every 150; the single-key families (`~k600`) both their windows,
    as the report's own-clips row. `--baseline`: a day, `latest` (the last day with scores),
    `release` (the last released day, web/results/data/history.json) or BEST_RELEASED_DAY.
  - **The plan is frozen first:** the expected families, clips, rungs and windows come from
    the baseline day's PLANNED jobs (its jobs.json), never from what was scored; every expected
    window must then have a well-formed stored curve and a scored candidate point, or the
    verdict is INCOMPLETE. Each point codes the benchmark's exact command (only the binary
    changes; the record's conditions, nceval.fairness.own_conditions, are checked). Clips:
    `--clips N` of the 30 (default 12), stratified by content class (every class present, the
    rest by largest remainder) and by kind (the long clips in their share), drawn by the day's
    seed; `--all` the 30. The rung rotates along the clips from a seeded offset, so a family
    codes every rung across its clips and a clip's rung changes from day to day.
  - **Distance to the curve:** per window and metric, the point's log-rate distance from the
    stored curve at its quality: the bitrate change at equal quality, the quantity BD-rate
    integrates (nceval.bdj.rd_curve's rules, the BD-rate PCHIP). J is the mean of the three
    metrics' % (PSNR-YUV, VMAF v1, MS-SSIM in dB). A point outside the curve's quality range
    is never extrapolated into a decision: it has only the bound the curve's monotone rise
    gives (`metric_distance`), and the end chord's figure is printed as a labelled diagnostic.
    A clip's windows, and a family's clips, are averaged in log (the report's once_per_clip).
  - **Verdict per clip:** over the limit when its J, or its proven lower bound, exceeds
    `--limit-pct`; within it when its J, or its proven upper bound, is at most the limit;
    otherwise undecided, and the clip is coded again at the nearest interior rung of its
    ladder (`followup_rung`), whose verdict decides; a proven excess at either rung stands.
  - **Verdict per family and overall:** FAIL when any clip is over the limit (a per-clip limit:
    the 12-03 regression was three clips, not the mean), whatever else is missing; else
    INCOMPLETE when any expected point is missing or undecided; else PASS. The mean with its
    95 % bootstrap interval is printed beside it. `--main`: main's build codes the same points;
    candidate minus main per clip is informational here (it separates the day's own change),
    this tool's verdict judges only the distance to the stored curve. Each clip's
    `paired_points` (JSON) hold candidate minus
    main at every rung the candidate coded, J and each metric: the candidate's rate over
    main's at equal quality from the two builds' own points in this run (main's log rate
    interpolated between its coded points; outside them only bounds: monotone, and with two
    points the secant of a concave curve; where the candidate's quality is below main's
    lowest point, main alone is coded at the rung below, and where it is above main's best
    point, at the rung above, `pending_support`); exactly 0 where
    the two required builds' latest successful encodes are the same stream. The result names
    each side's commit, binary and SHA-256 (`provenance`) and its selection; `expected` prints
    the plan a complete `--all` run of one codec holds.
  - **The limit (default 4 %) and its false alarms, ESTIMATES** (2026-12-04, the stored days
    11-28 to 12-03, all codecs). A single point reads over 3 / 4 / 5 % while its clip's
    full-curve BD-J is at most 1 % in about 1.0 / 0.5 / 0.3 % of cases: a rung disagreeing
    with the whole curve on real changes, not same-build noise (streams are deterministic).
    Replaying this tool's own draws (`calibrate`: 60 daily seeds x 5 day pairs, the families
    whose every drawn clip has a BD-J of at most 1 %, follow-up rungs included; 9,721 family
    draws, among them families whose streams did not change): 1.2 / 0.22 / 0.10 % FAIL. The
    external review's replay (the first version, keyed families) found 3.7 / 1.2 / 1.1 %.
    These are repeated draws on the same 30 clips, not independent trials: read a FAIL's
    clips before acting.
  - **Where:** `run` codes on the build box (pool_ab's coder: `localscreen.py fastloop
    --no-count`, untimed) and scores on this PC's GPU (pool_ab's scorer turn, `fleet.py
    score`), or on its CPUs with NC_SCORE_BACKEND=libvmaf (localscore.py: the same numbers).
    Every score used must belong to a stream this run coded with the build the run's
    manifest names (binary SHA-256, and the stream SHA-256 of that job's own encode record, as
    for every stored baseline and replayed point); a run name taken up again must match
    its manifest (builds, baseline, draw, limit, commands), else it is refused. `replay`
    takes the candidate's points from another stored history day (free, exact: our encodes are
    deterministic). `calibrate` reads every rung of every clip against the full-curve BD-J of
    two stored days, and replays the guard's own draws for its false-alarm rate.
"""

from __future__ import annotations

import argparse
import datetime
import functools
import hashlib
import json
import math
import os
import re
import shutil
import subprocess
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
import localscore  # noqa: E402
import report  # noqa: E402
from nceval import bdj, fairness, legacy_layers, perframe, recorded_rungs, retention  # noqa: E402
from nceval.pchip import Pchip  # noqa: E402

DATA = Path.home() / "nanocodec-data"
BENCH = DATA / "bench"
SUBSET = REPO / "eval" / "clipset" / "fast-subset.json"
#: The held-out VC-1K and AOM-CTC clips (eval/clipset/heldout_select.py: the rule and why).
HELDOUT = REPO / "eval" / "clipset" / "heldout-vc1k-ctc.json"
#: The results page's three datasets, as `--dataset` names them; ALL selects every one.
OURS, VC1K, CTC, ALL = "ours", "vc1k", "ctc", "all"
DATASETS = (OURS, VC1K, CTC)
#: Each held-out dataset's section of HELDOUT.
HELDOUT_KEYS = {VC1K: "vc1k", CTC: "aomctc"}
#: The datasets the history series stores curves for: the others have no baseline day, so
#: their figure is the paired candidate-minus-main one alone (never a faked baseline).
CURVE_DATASETS = frozenset({OURS})
#: A held-out template job's stand-in for the history day in its family name.
HELDOUT_TAG = "bp4"
RELEASES = REPO / "web" / "results" / "data" / "history.json"
#: The history series' runs of one chip (quality is the same on both: our streams are identical).
HISTORY_GLOB = "bp4-fasthist-*c8i"
SERIES = "c8i"
#: The default baseline (owner, 2026-12-04): the best released day; 0.11.0 for H.264.
BEST_RELEASED_DAY = "2026-12-01"
#: The default subset and the per-clip limit (J %, worse than the curve): 4 % (coordinator,
#: 2026-12-04, from the false-alarm estimates in the module doc).
DEFAULT_CLIPS = 12
LIMIT_PCT = 4.0
#: The window kinds: keyed every 150 frames, and the single-key 600-frame encode.
KEYED, SINGLE_KEY = "key", "k600"
LONG_FRAMES = 600
BOOTSTRAP, INTERVAL, SEED = 2000, report.INTERVAL, report.BOOTSTRAP_SEED
#: A quality this close to a curve's end is at the end (quality units: dB or VMAF points).
#: The same stream scored in another pass differs in the last bits (2026-12-04 live run: the
#: PSNR-YUV of identical streams 4e-14 to 8e-13 dB apart), which put 12 identical end-rung
#: points just outside their curves and coded 12 needless follow-up rungs.
END_TOLERANCE = 1e-9
#: Verdicts and their exit statuses (2 is argparse's usage error, and an empty selection's).
PASS, FAIL, INCOMPLETE = "PASS", "FAIL", "INCOMPLETE"
EXIT = {PASS: 0, FAIL: 1, INCOMPLETE: 3}
EMPTY_EXIT = 2
#: A clip's verdict at one rung; PAIRED_ONLY: a clip of a dataset without stored curves,
#: judged by its candidate-minus-main figure alone.
OVER, WITHIN, UNDECIDED, MISSING = "over", "within", "undecided", "missing"
PAIRED_ONLY = "paired"
#: The runs: the agents' swept scratch; the record of every run's outcome; the scorer's index.
ROOT = DATA / "scratch" / "curvecheck"
LEDGER = BENCH / "curvecheck" / "ledger.jsonl"
SCORE_INDEX = DATA / "cache" / "curvecheck-score-index"
#: The box's store of the held-out clips, whole, named by the dataset they come from (a clip
#: name is unique within its dataset, so a store never serves another dataset's file).
BOX_STORE = "nanocodec-data/work/curvecheck/clips-{dataset}"
RUN_NAME = re.compile(r"[A-Za-z0-9][A-Za-z0-9._-]{0,99}")
MANIFEST = "manifest.json"
#: Box minutes per 1,000 encodes of 150 frames (pool_ab's measurement); a 600-frame encode
#: counts four.
BOX_MINUTES_PER_1000 = {"ultrafast": 0.8, "veryfast": 1.0, "faster": 1.5, "fast": 2.0,
                        "medium": 2.5, "slow": 3.5, "slower": 5.0, "veryslow": 7.0}
#: The shortest box job nc-remote is told to expect: the first run of a box uploads the clips.
MIN_BOX_MINUTES = 10
#: Rounds of main-only support rungs (pending_support): each adds the rung below main's
#: lowest, or above its highest, for the clips still without a two-sided pair.
SUPPORT_ROUNDS = 3
#: Past the ladder's foot, main's support point is coded at this fraction of its lowest rate
#: (a diagnostic rate, not a benchmark rung: it only bounds main's curve below).
DIAGNOSTIC_FACTOR = 0.6
JUSTIFY = ("curvecheck: one point per held-out history clip against the stored curves, the "
           "regression guard before a stream-changing landing (quality only, untimed)")
FAMILY_RE = re.compile(r"^(nanocodec-[a-z0-9]+@[a-z]+)~([^~]+)(~k600)?$")


class NoVerdict(Exception):
    """The data to judge is not all there (a box or scorer failure, a report refusal): the
    verdict is INCOMPLETE (exit 3), with this cause, unless a FAIL is already proven."""


class Refusal(SystemExit):
    """A selection or input the tool cannot judge (exit EMPTY_EXIT, with the reason)."""

    def __init__(self, why: str):
        print(f"refused: {why}", file=sys.stderr)
        super().__init__(EMPTY_EXIT)


# --- the history ---------------------------------------------------------------------------

def day_runs(day: str) -> list[Path]:
    """The history runs holding `day`'s families (a day's own run and its fill runs)."""
    out = []
    for run in sorted(BENCH.glob(HISTORY_GLOB)):
        jobs = run / "jobs.json"
        if jobs.exists() and f'"history_day": "{day}"'.encode() in jobs.read_bytes():
            out.append(run)
    return out


def planned_days() -> list[str]:
    days = set()
    for run in BENCH.glob(HISTORY_GLOB):
        if (run / "jobs.json").exists():
            days.update(re.findall(rb'"history_day": "(\d{4}-\d\d-\d\d)"',
                                   (run / "jobs.json").read_bytes()))
    return sorted(d.decode() for d in days)


def released_days() -> dict[str, str]:
    """{day: release} of the stored days whose commit was released (the results pages'
    captions: "Release X, the PGO build of <commit>")."""
    commits = dict(re.findall(r"Release ([0-9.]+), the PGO build of ([0-9a-f]+)",
                              RELEASES.read_text()))
    out = {}
    for day in planned_days():
        commit = day_commit(day)
        for version, prefix in commits.items():
            if commit.startswith(prefix):
                out[day] = version
    return out


def day_commit(day: str) -> str:
    """The one history commit `day`'s jobs record, over all its runs (fills included)."""
    commits = {job["history_commit"] for _run, job in day_jobs(day)}
    if len(commits) != 1:
        raise Refusal(f"history day {day}: {len(commits)} commits in its runs "
                      f"({', '.join(sorted(c[:12] for c in commits)) or 'none'})")
    return commits.pop()


def resolve_baseline(name: str, codecs: list[str] | None = None) -> str:
    """A day; `latest`: the last day with scored points of the codecs; `release`: the last
    released day."""
    if name == "latest":
        for day in reversed(planned_days()):
            if day_points(day, codecs):
                return day
        raise Refusal("no history day has scored points")
    if name == "release":
        released = released_days()
        if not released:
            raise Refusal("no released history day")
        return sorted(released)[-1]
    if not re.fullmatch(r"\d{4}-\d\d-\d\d", name) or not day_runs(name):
        raise Refusal(f"no history day {name!r}")
    return name


def day_jobs(day: str, codecs: list[str] | None = None) -> list[tuple[Path, dict]]:
    """(run, job) of our families of `day` as PLANNED (jobs.json), a later run's job of the
    same id replacing an earlier one's (a fill). Each family has today's name of the rung its
    command runs (nceval.recorded_rungs; the id and command stay as stored); a rung retired
    since is left out."""
    out: dict[str, tuple[Path, dict]] = {}
    for run in day_runs(day):
        for job in json.loads((run / "jobs.json").read_text()):
            m = FAMILY_RE.match(job["family"])
            if not m or m.group(2) != day or (codecs and job["codec"] not in codecs):
                continue
            if job["id"] in out and out[job["id"]][1].get("history_commit") != \
                    job.get("history_commit"):
                raise Refusal(f"{job['id']}: {run.name} plans it for another commit than "
                              f"{out[job['id']][0].name}")
            out[job["id"]] = (run, job)
    return under_todays_names([(run, job, job["history_commit"]) for run, job in out.values()])


def under_todays_names(entries: list[tuple[Path, dict, str]]) -> list[tuple[Path, dict]]:
    """(run, job) of each (run, job, the commit whose rung names the job's command uses), the
    family by today's name; the jobs of rungs retired since left out."""
    named = [(run, job, recorded_rungs.today_family(job["family"], job["argv"], commit))
             for run, job, commit in entries]
    return [(run, {**job, "family": family}) for run, job, family in named if family]


def day_points(day: str, codecs: list[str] | None = None,
               manifest: dict | None = None) -> dict[str, dict]:
    """{job id: point} of `day`'s scored points (the report's loader, no timing checks), of the
    jobs `manifest` selects only (all with none), each bound to its own job's encode
    (`own_encode_points`). The selection comes before loading: a defect in a job the check
    does not use never reaches it (external review 4, 2026-12-04)."""
    by_run: dict[Path, dict[str, dict]] = defaultdict(dict)
    for run, job in day_jobs(day, codecs):
        if manifest is None or in_plan(job, manifest):
            by_run[run][job["id"]] = job
    points: dict[str, dict] = {}
    for run, jobs in by_run.items():
        for series_points in own_encode_points(run, jobs, f"history {day}: ").values():
            points.update(series_points)
    return points


def in_plan(job: dict, manifest: dict) -> bool:
    """Whether the manifest selects the job: its family, kind and clip, at a rung of its
    ladder."""
    m = FAMILY_RE.match(job["family"])
    key = (m.group(1), SINGLE_KEY if m.group(3) else KEYED, job["input"]) if m else None
    return key in manifest["ladders"] and job["rung"] in manifest["ladders"][key]


def own_encode_points(run: Path, jobs: dict[str, dict], label: str = "") -> dict[str, dict]:
    """{series: {job id: point}}: the report's loader over the jobs whose score is of their
    own encode (`own_encode_jobs`). The loader asks only that a score's stream be one of the
    series' streams and lets the score's hash stand for the encode's, so job A's point could
    carry job B's score (external review 3), and it refuses the whole series for a score
    whose stream is absent, which hid every other job's points, a proven FAIL among them
    (external review 4). A refusal by the loader is no verdict."""
    try:
        return report.load_series(run, own_encode_jobs(run, jobs, label), check_speed=False)
    except report.ReportRefusal as why:
        raise NoVerdict(f"{label}{run.name} refused by the report's checks: {why}") from why


def own_encode_jobs(run: Path, jobs: dict[str, dict], label: str = "") -> dict[str, dict]:
    """`jobs` less each job whose score, as the report's loader chooses it (the last record,
    a refusal never displacing a valid score), names another stream or series than the
    series' last encode record of the SAME job id (the record the loader merges): one pass
    over the raw records, per job, so jobs whose streams are legitimately identical (shared
    hashes in the history) keep their points."""
    kept = dict(jobs)
    for series_dir in sorted((run / "series").iterdir()) if (run / "series").exists() else []:
        encodes = {r["id"]: r for r in report.read_jsonl(
            series_dir / "encodes.jsonl", report.with_id_in(jobs))
            if report.is_job(r) and r.get("id") in jobs}
        scores: dict[str, dict] = {}
        for r in report.read_jsonl(series_dir / "scores.jsonl", report.with_id_in(jobs),
                                   report.without_per_frame):
            if r.get("id") not in jobs or \
                    ("refused" in r and r["id"] in scores and "refused" not in scores[r["id"]]):
                continue
            scores[r["id"]] = r
        for job_id, score in scores.items():
            if "refused" in score or job_id not in encodes:
                continue  # no point either way
            if score.get("series") != series_dir.name or \
                    score.get("stream_sha256") != encodes[job_id]["stream_sha256"]:
                print(f"{label}{job_id}: its score is of another stream than its encode: "
                      "left out", flush=True)
                kept.pop(job_id, None)
    return kept


def views(points: dict[str, dict], manifest: dict) -> dict[tuple[str, str, str, int], list[dict]]:
    """{(family, kind, clip, window): points by rate}, `family` as `nanocodec-<codec>@<preset>`
    whatever the points' tag, of the points the manifest selects only (its families, kinds,
    clips and ladders); every window a point serves (the report's with_windows). A point the
    report refuses to window is left out alone, so its clip's window has no figure and the
    rest of the selection is still judged: a defect in a point the check does not use never
    stops it, and one in a used point stays local to its clip, where a FAIL proven elsewhere
    still stands (external review 3, 2026-12-04)."""
    windowed: dict[str, dict] = {}
    for pid, p in points.items():
        m = FAMILY_RE.match(p["family"])
        key = (m.group(1), SINGLE_KEY if m.group(3) else KEYED, p["input"]) if m else None
        if key not in manifest["ladders"] or p["rung"] not in manifest["ladders"][key]:
            continue
        try:
            windowed.update(report.with_windows({pid: p}))
        except report.ReportRefusal as why:
            print(f"{pid}: refused by the report's checks, left out: {why}", flush=True)
    test, _ = report.curves(windowed)
    out = {}
    for family, clips in test.items():
        m = FAMILY_RE.match(family)
        kind = SINGLE_KEY if m.group(3) else KEYED
        for name, curve in clips.items():
            window = curve[0].get("window", curve[0]["frames"])
            out[(m.group(1), kind, report.base_clip(name), int(window))] = curve
    return out


# --- the distance to a curve ---------------------------------------------------------------

def metric_distance(curve: list[dict], point: dict, metric: str) -> dict:
    """The point's distance (%) from the stored curve on `metric`: its rate over the curve's
    rate at its quality, less one; negative is better; `low` and `high` its proven bounds.

    Outside the curve's quality range there is no figure, only the bound the curve's monotone
    rise gives: below the range the curve's rate there is under its lowest point's, so the
    distance is AT LEAST rate / lowest rate - 1; above it, AT MOST rate / highest rate - 1.
    `chord` is the end chord's figure (the straight line in quality and log rate through the
    two end points), a labelled diagnostic: its continuation may be steeper or flatter than the
    true curve, so it never decides (external review, 2026-12-04)."""
    rates, quality = bdj.rd_curve(report.bdj_curve(curve), metric, report.ENVELOPE, "baseline")
    raw = report.RAW[metric](point["pooled"])
    rate = point["kbps_coded"]
    if raw is None or not math.isfinite(raw) or not math.isfinite(rate) or rate <= 0:
        raise bdj.NoBd(f"candidate {metric}: no finite figure ({raw}, {rate} kbps)")
    q = bdj.QUALITY.get(metric, lambda x: x)(raw)
    if quality[0] - END_TOLERANCE <= q < quality[0] or \
            quality[-1] < q <= quality[-1] + END_TOLERANCE:
        q = min(max(q, quality[0]), quality[-1])  # at the end, by the scorer's rounding
    logs = [math.log10(r) for r in rates]
    if quality[0] <= q <= quality[-1]:
        pct = 100 * (10 ** (math.log10(rate) - float(Pchip(quality, logs)([q])[0])) - 1)
        return {"pct": pct, "low": pct, "high": pct, "range": None, "chord": None}
    below = q < quality[0]
    i, j = (0, 1) if below else (-2, -1)
    at = logs[i] + (q - quality[i]) * (logs[j] - logs[i]) / (quality[j] - quality[i])
    bound = 100 * (rate / (rates[0] if below else rates[-1]) - 1)
    return {"pct": None, "low": bound if below else None, "high": None if below else bound,
            "range": "below" if below else "above",
            "chord": 100 * (10 ** (math.log10(rate) - at) - 1)}


def mean_or_none(values: list[float | None]) -> float | None:
    return None if not values or None in values else float(np.mean(values))


def window_distance(curve: list[dict], point: dict) -> dict:
    """The three metrics' distances; J (their mean %) when all are in range, and J's proven
    bounds (`low` None: no lower bound; `high` None: no upper bound)."""
    try:
        metrics = {m: metric_distance(curve, point, m) for m in bdj.METRICS}
    except bdj.NoBd as why:
        return missing_window(str(why))
    return {"j": mean_or_none([d["pct"] for d in metrics.values()]),
            "low": mean_or_none([d["low"] for d in metrics.values()]),
            "high": mean_or_none([d["high"] for d in metrics.values()]),
            "chord": mean_or_none([d["pct"] if d["pct"] is not None else d["chord"]
                                   for d in metrics.values()]),
            "metrics": metrics}


def missing_window(why: str) -> dict:
    return {"j": None, "low": None, "high": None, "chord": None, "missing": why, "metrics": {}}


def log_mean(values: list[float]) -> float:
    """The mean of % changes taken in log (the report averages a clip's windows so)."""
    return 100 * math.expm1(float(np.mean([math.log1p(v / 100) for v in values])))


def clip_distance(windows: dict[int, dict], limit: float) -> dict:
    """A clip's J over its windows (in log), its bounds, and its verdict at this rung."""
    def combine(key: str) -> float | None:
        values = [w[key] for w in windows.values()]
        return None if not values or None in values else log_mean(values)
    out = {"j": combine("j"), "low": combine("low"), "high": combine("high"),
           "chord": combine("chord"), "windows": windows}
    out["verdict"] = clip_verdict(out, limit)
    return out


def clip_verdict(clip: dict, limit: float) -> str:
    """OVER when the clip is proven worse than the limit (its J or its lower bound); WITHIN
    when proven at most the limit (its J or its upper bound); MISSING when a window has no
    figure and no bound; else UNDECIDED."""
    if any(w.get("missing") for w in clip["windows"].values()) or not clip["windows"]:
        if clip["low"] is not None and clip["low"] > limit:
            return OVER
        return MISSING
    if clip["low"] is not None and clip["low"] > limit:
        return OVER
    if clip["high"] is not None and clip["high"] <= limit:
        return WITHIN
    return UNDECIDED


def followup_rung(rung: int, ladder: list[int]) -> int | None:
    """The interior rung of `ladder` nearest `rung`, other than it: where an undecided clip is
    coded again (its point is inside the curve unless the change is large, and then its bound
    decides)."""
    interior = [r for r in sorted(ladder)[1:-1] if r != rung] or \
        [r for r in sorted(ladder) if r != rung]
    return min(interior, key=lambda r: (abs(r - rung), r)) if interior else None


def bootstrap_log(values: list[float]) -> tuple[float, float, float]:
    """(mean, low, high) of clip % changes taken in log, with the 95 % bootstrap interval."""
    a = np.log1p(np.asarray(values, dtype=float) / 100)
    if not a.size:
        return math.nan, math.nan, math.nan
    means = a[np.random.default_rng(SEED).integers(0, a.size, (BOOTSTRAP, a.size))].mean(axis=1)
    lo, hi = np.quantile(means, [(1 - INTERVAL) / 2, (1 + INTERVAL) / 2])
    return tuple(float(100 * math.expm1(v)) for v in (a.mean(), lo, hi))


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


# --- the plan (frozen from the planned jobs) -----------------------------------------------

def selected(family: str, codecs: list[str] | None, presets: list[str] | None) -> bool:
    codec, preset = family.removeprefix(report.OURS_PREFIX).split("@")
    return (not codecs or codec in codecs) and (not presets or preset in presets)


def chosen_datasets(a) -> list[str]:
    return list(DATASETS) if a.dataset == ALL else [a.dataset]


def heldout_clips(dataset: str) -> list[dict]:
    return json.loads(HELDOUT.read_text())["datasets"][HELDOUT_KEYS[dataset]]["clips"]


def heldout_jobs(dataset: str, commit: str) -> list[tuple[Path, dict]]:
    """(run, job) of a held-out dataset's clips as the benchmark's BP-4 run of our families
    planned them (its exact commands, windows and rungs; HELDOUT names the run), each family
    named `<family>~bp4` and planned for `commit` (the baseline day's: the two runs' commands
    are of one form, which `check_conditions` checks on every coded job). The rungs' names are
    those of the run's own day (`names_commit`)."""
    run = BENCH / json.loads(HELDOUT.read_text())["datasets"][HELDOUT_KEYS[dataset]]["templates"]
    names = {c["name"] for c in heldout_clips(dataset)}
    planned = json.loads((run / "manifest.json").read_text())["procedure_commit"]
    return under_todays_names([
        (run, {**job, "family": f"{job['family']}~{HELDOUT_TAG}", "history_commit": commit,
               "names_commit": planned}, planned)
        for job in planned_jobs(run)
        if job["input"] in names and job["family"].startswith(report.OURS_PREFIX)])


@functools.cache
def planned_jobs(run: Path) -> tuple[dict, ...]:
    return tuple(json.loads((run / "jobs.json").read_text()))


def dataset_jobs(baseline: str, codecs: list[str] | None,
                 datasets: list[str]) -> list[tuple[Path, dict, str]]:
    """(run, job, dataset) of every planned point of `datasets`: "ours" from the baseline
    day's history jobs, the others from their BP-4 runs (`heldout_jobs`)."""
    out = [(run, job, OURS) for run, job in day_jobs(baseline, codecs)] if OURS in datasets \
        else []
    commit = day_commit(baseline) if set(datasets) - {OURS} else ""
    for dataset in datasets:
        if dataset != OURS:
            out += [(run, job, dataset) for run, job in heldout_jobs(dataset, commit)
                    if not codecs or job["codec"] in codecs]
    return out


def subset_of(dataset: str, longs: set[str]) -> dict[str, dict]:
    """{clip: {"class", "long"}} of a dataset's held-out subset."""
    if dataset == OURS:
        return {c["name"]: {"class": c["class"], "long": c["name"] in longs}
                for c in json.loads(SUBSET.read_text())["clips"]}
    return {c["name"]: {"class": c["class"], "long": c["frames"] >= LONG_FRAMES}
            for c in heldout_clips(dataset)}


def plan(baseline: str, a, date: str | None = None) -> dict:
    """The expected manifest, from PLANNED jobs only (the baseline day's for "ours", the BP-4
    run's for VC-1K and AOM-CTC): {"picks": {(family, kind): {clip: rung}}, "ladders":
    {(family, kind, clip): [rungs]}, "windows": {(family, kind, clip): [windows]}, "datasets":
    {clip: dataset}}. Each dataset's clips are drawn apart (`--clips N` of each, `--all` every
    one). Refuses an empty selection or a requested codec or preset the plan does not hold."""
    date = date or a.date
    entries = dataset_jobs(baseline, a.codec, chosen_datasets(a))
    longs = {j["input"] for _r, j, _d in entries if j["frames"] == LONG_FRAMES}
    chosen: dict[str, str] = {}
    for dataset in chosen_datasets(a):
        subset = subset_of(dataset, longs)
        for clip in pick_clips(subset, len(subset) if a.all else a.clips, date):
            chosen[clip] = dataset
    jobs = [job for _run, job, _dataset in entries]
    ladders: dict[tuple, set] = defaultdict(set)
    windows: dict[tuple, set] = defaultdict(set)
    families = set()
    for job in jobs:
        m = FAMILY_RE.match(job["family"])
        families.add(m.group(1))
        kind = SINGLE_KEY if m.group(3) else KEYED
        if job["input"] not in chosen or (kind == SINGLE_KEY and not a.single_key) \
                or not selected(m.group(1), a.codec, a.preset):
            continue
        ladders[(m.group(1), kind, job["input"])].add(job["rung"])
        windows[(m.group(1), kind, job["input"])].update(report.served_windows(job))
    for codec in a.codec or []:
        if not any(f.startswith(f"{report.OURS_PREFIX}{codec}@") for f in families):
            raise Refusal(f"the {baseline} plan has no {codec} family")
    for preset in a.preset or []:
        if not any(f.endswith(f"@{preset}") and selected(f, a.codec, None) for f in families):
            raise Refusal(f"the {baseline} plan has no {preset} preset of {a.codec or 'any'}")
    if not ladders:
        raise Refusal(f"an empty selection: no planned point of {baseline} matches")
    by_family: dict[tuple, dict[str, list[int]]] = defaultdict(dict)
    for (family, kind, clip), ladder in ladders.items():
        by_family[(family, kind)][clip] = sorted(ladder)
    picks = {key: rungs(sorted(by_clip), by_clip, date, f"{key[0]}{key[1]}")
             for key, by_clip in sorted(by_family.items())}
    return {"picks": picks, "ladders": {k: sorted(v) for k, v in ladders.items()},
            "windows": {k: sorted(v) for k, v in windows.items()},
            "datasets": {clip: chosen[clip] for (_f, _k, clip) in sorted(ladders)}}


def dataset_of(manifest: dict, clip: str) -> str:
    """A clip's dataset (a manifest without the map is all "ours": the history's)."""
    return manifest.get("datasets", {}).get(clip, OURS)


def family_name(family: str, kind: str) -> str:
    return f"{family}{report.SINGLE_KEY_SUFFIX if kind == SINGLE_KEY else ''}"


# --- the judgement -------------------------------------------------------------------------

def judge_point(base_views: dict, side_views: dict, family: str, kind: str, clip: str,
                windows: list[int], rung: int, limit: float, ladder: list[int]) -> dict:
    """The clip at one rung: every planned window judged against its stored curve, or marked
    missing (a planned baseline rung without its scored point, a refused curve, no candidate
    point). The stored curve must hold every rung of the planned `ladder`, checked on the
    stored points before the envelope (a point the envelope then drops is fine): two points
    make a curve for the BD library, and a curve without its interior rungs can turn a +10 %
    clip into -42 % (external review, 2026-12-04)."""
    out = {}
    for window in windows:
        curve = base_views.get((family, kind, clip, window))
        point = next((p for p in side_views.get((family, kind, clip, window), [])
                      if p["rung"] == rung), None)
        lacking = sorted(set(ladder) - {p["rung"] for p in curve or []})
        if not curve:
            out[window] = missing_window("no stored baseline curve")
        elif lacking:
            out[window] = missing_window(f"the baseline lacks its planned rungs {lacking}")
        elif point is None:
            out[window] = missing_window("no scored point")
        else:
            out[window] = window_distance(curve, point)
    return {"rung": rung, **clip_distance(out, limit)}


def clip_row(base_views: dict, side_views: dict, manifest: dict, family: str, kind: str,
             clip: str, limit: float, followups: dict) -> dict:
    """A clip's points (the drawn rung, then its follow-up when that was coded) and its
    verdict: OVER at either rung stands; else the last decided rung's."""
    windows = manifest["windows"][(family, kind, clip)]
    ladder = manifest["ladders"][(family, kind, clip)]
    points = [judge_point(base_views, side_views, family, kind, clip, windows,
                          manifest["picks"][(family, kind)][clip], limit, ladder)]
    second = followups.get((family, kind, clip))
    if second is not None:
        points.append(judge_point(base_views, side_views, family, kind, clip, windows,
                                  second, limit, ladder))
    verdicts = [p["verdict"] for p in points]
    if OVER in verdicts:
        verdict = OVER
    elif WITHIN in verdicts:
        verdict = WITHIN
    else:
        verdict = MISSING if MISSING in verdicts else UNDECIDED
    decided = next((p for p in reversed(points) if p["verdict"] == verdict), points[-1])
    return {"verdict": verdict, "points": points, "j": decided["j"], "low": decided["low"],
            "high": decided["high"], "rung": decided["rung"]}


def quality_rate(point: dict, metric: str) -> tuple[float, float] | None:
    """(quality, kbps) of a coded point on `metric` (dB for MS-SSIM, as the curves), or None."""
    raw = report.RAW[metric](point["pooled"])
    rate = point.get("kbps_coded")
    if raw is None or rate is None or not math.isfinite(raw) or not math.isfinite(rate) \
            or rate <= 0:
        return None
    return bdj.QUALITY.get(metric, lambda x: x)(raw), rate


def direct_metric(cand: dict, main: list[dict], metric: str) -> dict:
    """The candidate point's rate over main's at equal quality on `metric` (%), from MAIN'S
    OWN coded points of the same clip and window (the drawn rung, any follow-up and support
    rungs), never the stored history curve, by the benchmark's own rules: main's points go
    through the benchmark envelope (a point another dominates is dropped: nceval.bdj.rd_curve)
    and the benchmark's interpolation (`metric_distance`, PCHIP in log rate). Between main's
    points that is the figure (an interpolated estimate); outside them only the monotone bound
    (quality rises with rate, nothing more is assumed: 4th external review, 2026-12-05): above
    main's best quality main needs at least that point's rate (an upper bound on the penalty),
    below its worst at most that point's (a lower bound). One envelope point gives the same
    two bounds. `low`/`high` None: unbounded that way."""
    none = {"j": None, "low": None, "high": None}
    if quality_rate(cand, metric) is None:
        return none
    try:
        found = metric_distance(main, cand, metric)
        return {"j": found["pct"], "low": found["low"], "high": found["high"]}
    except bdj.NoBd:
        pass  # fewer than two envelope points: the monotone bounds of the one there is
    q, rate = quality_rate(cand, metric)
    sides = [s for s in (quality_rate(p, metric) for p in main) if s is not None]
    if not sides:
        return none
    qm, rm = max(sides, key=lambda s: (s[0], -s[1]))  # the envelope's single point
    pct = 100 * (rate / rm - 1)
    return {"j": pct if q == qm else None, "low": pct if q <= qm else None,
            "high": pct if q >= qm else None}


def combine_bounds(figures: list[dict], mean) -> dict:
    """Figures combined with `mean` (a list -> float): each of j/low/high only when every
    figure has it."""
    def one(key: str) -> float | None:
        values = [f[key] for f in figures]
        return mean(values) if values and None not in values else None
    return {"j": one("j"), "low": one("low"), "high": one("high")}


def paired_points(cand_views: dict, main_views: dict, key: tuple, windows: list[int],
                  rungs: list[int], identical: set[int]) -> list[dict]:
    """Candidate minus main at each rung the candidate coded (a follow-up adds evidence, it
    never replaces the drawn rung's): the candidate's rate over main's at equal quality, J and each
    metric, from the two builds' OWN points coded in this run (`direct_metric`; the stored
    history curve only plans the points), each window's figure taken in log as for J. An
    interval where main's points do not bracket the candidate's quality (bounds only; never
    an extrapolation). Exactly 0 where the two required builds' latest successful encodes of
    the point are the same stream (`identical`, from `identical_streams`)."""
    zero = {"j": 0.0, "low": 0.0, "high": 0.0}
    out = []
    for rung in rungs:
        if rung in identical:
            out.append({"rung": rung, **zero, "metrics": {m: dict(zero) for m in bdj.METRICS},
                        "identical": True})
            continue
        per_window = []
        for window in windows:
            cand = next((p for p in cand_views.get((*key, window), []) if p["rung"] == rung),
                        None)
            main = main_views.get((*key, window), [])
            per_window.append({m: direct_metric(cand, main, m) if cand else
                               {"j": None, "low": None, "high": None} for m in bdj.METRICS})
        metrics = {m: combine_bounds([w[m] for w in per_window], log_mean)
                   for m in bdj.METRICS}
        j = combine_bounds([combine_bounds(list(w.values()), lambda v: float(np.mean(v)))
                            for w in per_window], log_mean)
        out.append({"rung": rung, **j, "metrics": metrics, "identical": False})
    return out


def lower_rung(rung: int, ladder: list[int]) -> int | None:
    below = [r for r in ladder if r < rung]
    return max(below) if below else None


def higher_rung(rung: int, ladder: list[int]) -> int | None:
    above = [r for r in ladder if r > rung]
    return min(above) if above else None


def judge(base_views: dict, cand_views: dict, manifest: dict, limit: float,
          main_views: dict | None = None, followups: dict | None = None,
          identical: dict | None = None) -> dict:
    """Every planned family and clip judged; the overall verdict and the counts.
    `identical`: {(family, kind, clip): rungs where both builds coded the same stream}."""
    if not math.isfinite(limit) or limit < 0:
        raise Refusal(f"a per-clip limit must be a finite non-negative %, not {limit}")
    followups = followups or {}
    families = {}
    for (family, kind), by_clip in manifest["picks"].items():
        rows = {}
        for clip in by_clip:
            dataset = dataset_of(manifest, clip)
            if dataset not in CURVE_DATASETS:
                row = paired_only_row(cand_views, main_views, manifest, family, kind, clip)
            else:
                row = clip_row(base_views, cand_views, manifest, family, kind, clip, limit,
                               followups)
            row["dataset"] = dataset
            if main_views is not None and dataset not in CURVE_DATASETS:
                row["paired_points"] = paired_points(
                    cand_views, main_views, (family, kind, clip),
                    manifest["windows"][(family, kind, clip)], [row["rung"]],
                    (identical or {}).get((family, kind, clip), set()))
            elif main_views is not None:
                main = clip_row(base_views, main_views, manifest, family, kind, clip, limit,
                                followups)
                # every scheduled main observation, the follow-up and its windows included:
                # main's first-rung verdict must not stand in for a missing follow-up (external
                # review 3); a present but undecided main point is reported as its interval
                missing = any(w.get("missing") for q in main["points"]
                              for w in q["windows"].values())
                row["main"] = {**{k: main[k] for k in ("verdict", "j", "low", "high", "rung")},
                               "missing": missing}
                same = next((q for q in main["points"] if q["rung"] == row["rung"]), None)
                if row["j"] is not None and same is not None and same["j"] is not None:
                    row["paired"] = row["j"] - same["j"]
                row["paired_points"] = paired_points(
                    cand_views, main_views, (family, kind, clip),
                    manifest["windows"][(family, kind, clip)],
                    [q["rung"] for q in row["points"]],
                    (identical or {}).get((family, kind, clip), set()))
            rows[clip] = row
        families[family_name(family, kind)] = family_summary(rows, main_views is not None)
    verdicts = {f["verdict"] for f in families.values()}
    verdict = FAIL if FAIL in verdicts else INCOMPLETE if INCOMPLETE in verdicts else PASS
    expected = sum(len(v) for v in manifest["picks"].values())
    return {"verdict": verdict, "limit_pct": limit, "families": families,
            "expected_clips": expected,
            "judged_clips": sum(f["decided"] for f in families.values()),
            "expected_windows": sum(len(manifest["windows"][(f, k, c)])
                                    for (f, k), by in manifest["picks"].items() for c in by)}


def paired_only_row(cand_views: dict, main_views: dict | None, manifest: dict, family: str,
                    kind: str, clip: str) -> dict:
    """A clip of a dataset without stored curves: no distance to a curve and no per-clip
    limit, only its candidate-minus-main pair at the drawn rung (`paired_points`). MISSING
    when either build's point of a planned window is not scored (or no main build was
    asked for: nothing would judge the clip)."""
    rung = manifest["picks"][(family, kind)][clip]
    windows = manifest["windows"][(family, kind, clip)]

    def scored(views_: dict | None) -> bool:
        return views_ is not None and all(
            any(p["rung"] == rung for p in views_.get((family, kind, clip, w), []))
            for w in windows)
    row = {"verdict": PAIRED_ONLY if scored(cand_views) and scored(main_views) else MISSING,
           "points": [{"rung": rung, "verdict": PAIRED_ONLY, "j": None, "low": None,
                       "high": None, "chord": None, "windows": {}}],
           "j": None, "low": None, "high": None, "rung": rung}
    if main_views is not None:
        row["main"] = {"verdict": PAIRED_ONLY, "j": None, "low": None, "high": None,
                       "rung": rung, "missing": not scored(main_views)}
    return row


def clip_pair(row: dict) -> float | None:
    """A clip's candidate-minus-main figure (J %): its paired points' exact figures averaged in
    log; None when any is only bounded (main's points do not bracket it) or absent."""
    values = [p["j"] for p in row.get("paired_points", [])]
    return log_mean(values) if values and None not in values else None


def dataset_summary(rows: dict, paired: bool) -> dict:
    """One dataset's (or all datasets') clips of a family: the paired candidate-minus-main
    mean with its 95 % bootstrap interval (`clip_pair`, every dataset alike), the clips it
    rests on, those with a bounded pair only, and, where the dataset has stored curves, the
    distance-to-curve mean."""
    pairs = {c: clip_pair(r) for c, r in rows.items()} if paired else {}
    exact = [v for v in pairs.values() if v is not None]
    curves = [r["j"] for r in rows.values() if r["j"] is not None]
    return {"clips": len(rows),
            "baseline_curves": all(r["dataset"] in CURVE_DATASETS for r in rows.values()),
            "paired": bootstrap_log(exact) if exact else None, "paired_clips": len(exact),
            "bounded_only": sorted(c for c, v in pairs.items() if v is None),
            "curve_mean": bootstrap_log(curves) if curves else None,
            "curve_clips": len(curves)}


def family_summary(rows: dict, paired: bool) -> dict:
    over = sorted((c for c, r in rows.items() if r["verdict"] == OVER),
                  key=lambda c: -(rows[c]["j"] if rows[c]["j"] is not None else rows[c]["low"]))
    open_ = sorted(c for c, r in rows.items() if r["verdict"] in (MISSING, UNDECIDED))
    # a requested main build is part of the run: its missing points are no verdict too (an
    # undecided main point is reported as its interval)
    main_missing = sorted(c for c, r in rows.items() if paired and r["main"]["missing"])
    exact = [r["j"] for r in rows.values() if r["j"] is not None]
    mean, lo, hi = bootstrap_log(exact)
    pairs = [r["paired"] for r in rows.values() if "paired" in r]
    present = [d for d in DATASETS if any(r.get("dataset", OURS) == d for r in rows.values())]
    by_dataset = {d: dataset_summary({c: r for c, r in rows.items()
                                      if r.get("dataset", OURS) == d}, paired)
                  for d in present}
    if len(present) > 1:
        by_dataset[ALL] = dataset_summary(rows, paired)
    return {"verdict": FAIL if over else INCOMPLETE if open_ or main_missing or not rows
            else PASS,
            "clips": rows, "over_limit": over, "not_judged": open_, "main_missing": main_missing,
            "decided": sum(r["verdict"] in (OVER, WITHIN, PAIRED_ONLY) for r in rows.values()),
            "mean": mean, "low": lo, "high": hi, "exact": len(exact),
            "paired_mean": bootstrap_log(pairs) if paired and pairs else None,
            "datasets": by_dataset}


def pending_followups(result: dict, manifest: dict) -> dict[tuple, int]:
    """{(family, kind, clip): rung} for every UNDECIDED clip that has an interior rung left."""
    out = {}
    for (family, kind), by_clip in manifest["picks"].items():
        rows = result["families"][family_name(family, kind)]["clips"]
        for clip, rung in by_clip.items():
            if rows[clip]["verdict"] == UNDECIDED and len(rows[clip]["points"]) == 1:
                second = followup_rung(rung, manifest["ladders"][(family, kind, clip)])
                if second is not None:
                    out[(family, kind, clip)] = second
    return out


def pending_support(result: dict, manifest: dict, main_rungs: dict[tuple, set[int]]
                    ) -> dict[tuple, int]:
    """{(family, kind, clip): rung} MAIN alone is coded at, in a paired run, for every clip a
    paired figure of which is bounded one way only (`direct_metric`):
    - no upper bound (the candidate's quality below main's lowest coded point, so main's rate
      there is unknown): the ladder rung below main's lowest coded one, or past the ladder's
      foot a diagnostic rate below it;
    - else no lower bound (the candidate's quality above main's best coded point, a change
      that codes the clip at a slightly higher rate and quality: only the candidate's rate
      over main's bounds it from above): the ladder rung above main's highest coded one. Past
      the ladder's top there is none: the figure keeps its upper bound, reported as such.
    Iterated (SUPPORT_ROUNDS) until main's points bracket the candidate's quality. Main only:
    a candidate point there would be one more figure to pair."""
    def one_sided(points: list[dict], key: str) -> bool:
        return any(q[key] is None or any(m[key] is None for m in q["metrics"].values())
                   for q in points if not q["identical"])

    out = {}
    for (family, kind), by_clip in manifest["picks"].items():
        rows = result["families"][family_name(family, kind)]["clips"]
        for clip in by_clip:
            points = rows[clip].get("paired_points", [])
            coded = main_rungs.get((family, kind, clip), set())
            ladder = manifest["ladders"][(family, kind, clip)]
            if not coded:
                continue
            if one_sided(points, "high"):
                # a main point BELOW the candidate's quality: the ladder rung below main's
                # lowest, past the ladder's foot a diagnostic rate (DIAGNOSTIC_FACTOR of it)
                extra = lower_rung(min(coded), ladder) or int(min(coded) * DIAGNOSTIC_FACTOR)
            elif one_sided(points, "low"):
                # a main point ABOVE the candidate's quality: the ladder rung above main's
                # highest (none past the ladder's top)
                extra = higher_rung(max(coded), ladder)
            else:
                continue
            if extra is not None:
                out[(family, kind, clip)] = extra
    return out


def describe(result: dict) -> str:
    lines = [f"curve check: {result['candidate']} against the {result['baseline']} curves "
             f"({result.get('baseline_commit', '?')[:12]}; draw {result['date']}, "
             f"{result['clips']} clips, per-clip limit +{result['limit_pct']:g} % J): "
             f"{result['verdict']} ({result['judged_clips']} of {result['expected_clips']} "
             "clip points decided)"]
    for family, f in result["families"].items():
        lines.append(f"\n{family}: {f['verdict']}  mean {f['mean']:+.2f} % [{f['low']:+.2f}, "
                     f"{f['high']:+.2f}] over {f['exact']} clips"
                     + (f"; over the limit: {', '.join(f['over_limit'])}" if f["over_limit"]
                        else "")
                     + (f"; not judged: {', '.join(f['not_judged'])}" if f["not_judged"] else "")
                     + (f"; main missing: {', '.join(f['main_missing'])}" if f["main_missing"]
                        else ""))
        if f["paired_mean"]:
            m, lo, hi = f["paired_mean"]
            lines.append(f"  candidate - main at the same points (informational): {m:+.2f} % "
                         f"[{lo:+.2f}, {hi:+.2f}]")
        lines += [f"  {line}" for line in dataset_lines(f.get("datasets", {}))]
        for clip in sorted(f["clips"], key=lambda c: -sort_value(f["clips"][c])):
            lines.append("  " + clip_line(clip, f["clips"][clip]))
    return "\n".join(lines)


DATASET_NAMES = {OURS: "ours", VC1K: "VC-1K", CTC: "AOM-CTC", ALL: "all three"}


def dataset_lines(by_dataset: dict) -> list[str]:
    """Per dataset: the paired candidate-minus-main mean [95 % interval] and the clips it rests
    on; for a dataset without stored curves, that it is the whole result."""
    def figure(value) -> str:
        return "n/a" if value is None else \
            f"{value[0]:+.2f} % [{value[1]:+.2f}, {value[2]:+.2f}]"
    out = []
    for dataset, d in by_dataset.items():
        text = (f"{DATASET_NAMES[dataset]:9} paired cand - main {figure(d['paired'])} on "
                f"{d['paired_clips']} of {d['clips']} clips")
        if d["bounded_only"]:
            text += f" ({len(d['bounded_only'])} bounded only, left out)"
        if dataset != ALL and not d["baseline_curves"]:
            text += "; no baseline-day curves: paired vs main only"
        elif d["curve_mean"] is not None:
            text += f"; vs baseline curves {figure(d['curve_mean'])} on {d['curve_clips']}"
        out.append(text)
    return out


def sort_value(row: dict) -> float:
    for key in ("j", "low", "high"):
        if row[key] is not None:
            return row[key]
    return math.inf


def clip_line(clip: str, row: dict) -> str:
    def figure(p: dict) -> str:
        if p["j"] is not None:
            return f"{p['j']:+.2f}"
        text = f">={p['low']:+.2f}" if p["low"] is not None else \
            f"<={p['high']:+.2f}" if p["high"] is not None else "n/a"
        return text + (f" (end chord {p['chord']:+.1f}, not judged)" if p["chord"] is not None
                       else "")
    points = "; then ".join(f"{figure(p)} % at cbr{p['rung']}" for p in row["points"])
    extra = f"  main {row['main']['j']:+.2f}" if row.get("main", {}).get("j") is not None else ""
    extra += f"  paired {row['paired']:+.2f}" if "paired" in row else ""
    pair = clip_pair(row)
    extra += f"  cand-main {pair:+.2f}" if pair is not None else \
        "  cand-main bounded only" if row.get("paired_points") else ""
    return f"{row['verdict']:9} [{row.get('dataset', OURS)}] {points}  {clip}{extra}"


# --- replay and calibration (stored days: free) --------------------------------------------

def replay(a) -> dict:
    baseline = resolve_baseline(a.baseline, a.codec)
    manifest = plan(baseline, a)
    base = views(day_points(baseline, a.codec, manifest), manifest)
    cand = views(day_points(resolve_baseline(a.day), a.codec, manifest), manifest)
    main = views(day_points(resolve_baseline(a.main_day), a.codec, manifest), manifest) \
        if a.main_day else None
    first = judge(base, cand, manifest, a.limit_pct, main)
    followups = pending_followups(first, manifest)
    result = judge(base, cand, manifest, a.limit_pct, main, followups) if followups else first
    return {**result, "candidate": f"history {a.day}", "baseline": baseline,
            "baseline_commit": day_commit(baseline), "date": a.date,
            "clips": len({c for p in manifest["picks"].values() for c in p})}


def full_bd(base: dict, cand: dict, family: str, kind: str, clip: str) -> float | None:
    """The clip's BD-J (%) of `cand`'s whole curve against `base`'s, its windows in log."""
    values = []
    for (f, k, c, window), curve in base.items():
        if (f, k, c) != (family, kind, clip):
            continue
        if (f, k, c, window) not in cand:
            return None
        value = bdj.bd_j(report.bdj_curve(cand[(f, k, c, window)]), report.bdj_curve(curve),
                         report.ENVELOPE)
        if value is None:
            return None
        values.append(value)
    return log_mean(values) if values else None


def calibrate(a) -> dict:
    """Every rung of every clip of `--day` against the `--baseline` curves, beside the full
    curves' BD-J (one point minus BD-J, where the point is in range), and the guard's own draws
    replayed over `--dates` seeds: how often a family whose every drawn clip has a BD-J of at
    most 1 % reads OVER at 3, 4 and 5 % (the false-alarm rate, follow-ups included)."""
    baseline = resolve_baseline(a.baseline)
    everything = plan(baseline, argparse.Namespace(**{**vars(a), "all": True}))
    base = views(day_points(baseline, a.codec, everything), everything)
    cand = views(day_points(a.day, a.codec, everything), everything)
    truth = {key: full_bd(base, cand, *key) for key in everything["ladders"]}
    families = {}
    for (family, kind, clip), ladder in everything["ladders"].items():
        windows = everything["windows"][(family, kind, clip)]
        f = families.setdefault(family_name(family, kind), {"errors": [], "points": 0})
        for rung in ladder:
            p = judge_point(base, cand, family, kind, clip, windows, rung, LIMIT_PCT, ladder)
            f["points"] += 1
            if p["j"] is not None and truth[(family, kind, clip)] is not None:
                f["errors"].append(p["j"] - truth[(family, kind, clip)])
    out = {name: {"points": f["points"], "in_range": len(f["errors"]),
                  "error_mean": float(np.mean(f["errors"])) if f["errors"] else None,
                  "error_sd": float(np.std(f["errors"], ddof=1)) if len(f["errors"]) > 1
                  else None} for name, f in families.items()}
    alarms = false_alarms(a, baseline, base, cand, truth)
    errors = [e for f in families.values() for e in f["errors"]]
    return {"day": a.day, "baseline": baseline, "families": out, "false_alarms": alarms,
            "error_mean": float(np.mean(errors)) if errors else None,
            "error_sd": float(np.std(errors, ddof=1)) if len(errors) > 1 else None}


FALSE_ALARM_LIMITS = (3.0, 4.0, 5.0)
QUIET_BD_J = 1.0


def false_alarms(a, baseline: str, base: dict, cand: dict, truth: dict) -> dict:
    """{limit: [tripped, quiet family draws]} over `a.dates` daily seeds from 2026-09-01."""
    start = datetime.date(2026, 9, 1)
    counts = {limit: [0, 0] for limit in FALSE_ALARM_LIMITS}
    for day in range(a.dates):
        date = (start + datetime.timedelta(days=day)).isoformat()
        manifest = plan(baseline, a, date)
        for limit in FALSE_ALARM_LIMITS:
            result = judge(base, cand, manifest, limit)
            followups = pending_followups(result, manifest)
            if followups:
                result = judge(base, cand, manifest, limit, None, followups)
            for (family, kind), by_clip in manifest["picks"].items():
                values = [truth.get((family, kind, c)) for c in by_clip]
                f = result["families"][family_name(family, kind)]
                if None in values or max(values) > QUIET_BD_J or f["verdict"] == INCOMPLETE:
                    continue
                counts[limit][1] += 1
                counts[limit][0] += f["verdict"] == FAIL
    return {str(k): v for k, v in counts.items()}


def describe_calibration(result: dict) -> str:
    def num(v, fmt):
        return format(v, fmt) if v is not None else "n/a"
    lines = [f"calibration: one point of {result['day']} against the {result['baseline']} "
             f"curves, every rung of every clip, against the full-curve BD-J"]
    for name, f in result["families"].items():
        lines.append(f"  {name}: {f['in_range']} of {f['points']} points in range; one point "
                     f"- BD-J mean {num(f['error_mean'], '+.2f')}, sd {num(f['error_sd'], '.2f')}")
    lines.append(f"  all: mean {num(result['error_mean'], '+.2f')}, "
                 f"sd {num(result['error_sd'], '.2f')}")
    for limit, (tripped, draws) in result["false_alarms"].items():
        lines.append(f"  false alarms at {float(limit):g} %: {tripped} of {draws} family draws "
                     f"whose every clip has BD-J <= {QUIET_BD_J:g} %")
    return "\n".join(lines)


# --- run: a build coded on the box ---------------------------------------------------------

def check_conditions(job: dict) -> None:
    """The job's command carries the benchmark record's conditions for our encoder."""
    want = [x.replace("{KBPS}", str(job["kbps"])) for x in fairness.own_conditions("cbr")]
    argv = job["argv"]
    start = argv.index("--buffer-ms")
    if argv[start:start + len(want)] != want:
        raise Refusal(f"{job['id']}: its command's conditions differ from the benchmark "
                      f"record's ({argv[start:start + len(want)]} against {want})")


def file_sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with open(path, "rb") as fh:
        for block in iter(lambda: fh.read(1 << 20), b""):
            digest.update(block)
    return digest.hexdigest()


def templates_of(baseline: str) -> dict[tuple, tuple[Path, dict]]:
    """{(family, kind, clip, rung): (run, job)} of every planned point a run may code: the
    baseline day's and the held-out datasets' (`dataset_jobs`)."""
    out = {}
    for run_dir, job, _dataset in dataset_jobs(baseline, None, list(DATASETS)):
        m = FAMILY_RE.match(job["family"])
        out[(m.group(1), SINGLE_KEY if m.group(3) else KEYED, job["input"], job["rung"])] = \
            (run_dir, job)
    return out


#: The command flags that carry a CBR point's rate (fairness record: --bitrate {KBPS}
#: --peak-bitrate {KBPS}).
RATE_FLAGS = ("--bitrate", "--peak-bitrate")


def diagnostic_template(templates: dict, key: tuple, rung: int) -> tuple[Path, dict]:
    """A main-only support point below the ladder's foot (pending_support): the foot's job,
    its rate scaled by rung / foot rung, the same command otherwise."""
    foot = min(r for (*k, r) in templates if tuple(k) == key)
    run_dir, job = templates[(*key, foot)]
    kbps = max(1, round(job["kbps"] * rung / foot))
    argv = list(job["argv"])
    for i, arg in enumerate(argv[:-1]):
        if arg in RATE_FLAGS:
            argv[i + 1] = str(kbps)
    return run_dir, {**job, "argv": argv, "kbps": kbps, "rung": rung,
                     "id": f"{job['id']}~diagnostic{rung}"}


def support_rungs(value: int | list[int]) -> list[int]:
    """A manifest's support entry: a list of rungs (one rung in runs of 2026-12-05 morning)."""
    return [value] if isinstance(value, int) else list(value)


def with_support(manifest: dict, run: Path) -> dict:
    """The manifest with main's support rungs (the run manifest's "support", diagnostic rates
    below the ladder's foot included) in its ladders: what main's points are viewed with."""
    record = json.loads((run / MANIFEST).read_text())
    ladders = {k: list(v) for k, v in manifest["ladders"].items()}
    for joined, rungs in record.get("support", {}).items():
        family, kind, clip = joined.split("|")
        ladders[(family, kind, clip)] = sorted(set(ladders.get((family, kind, clip), [])) |
                                               set(support_rungs(rungs)))
    return {**manifest, "ladders": ladders}


def point_jobs(name: str, run: Path, templates: dict, points: dict[tuple, int],
               builds: dict[str, str], commits: dict[str, str | None]) -> list[dict]:
    """The jobs coding `points` ({(family, kind, clip): rung}) with each build ({tag: SHA-256}):
    the baseline day's command with the binary swapped, family `<family>~<tag>`, its rung by the
    name the build's commit (`commits`, None: not known) has for it. A build without the rung is
    refused."""
    jobs = []
    for tag, digest in builds.items():
        named = f"nanocodec-{tag}"
        for (family, kind, clip), rung in sorted(points.items()):
            run_dir, job = templates.get((family, kind, clip, rung)) or \
                diagnostic_template(templates, (family, kind, clip), rung)
            check_conditions(job)
            fam = f"{family}~{tag}" + (report.SINGLE_KEY_SUFFIX if kind == SINGLE_KEY else "")
            # The day's command as this build must run it to code what the day coded
            # (nceval.legacy_layers); the stored argv stays the job's identity (jobs_digest).
            argv, translated = legacy_layers.current_argv(job["argv"], job["history_commit"])
            try:
                argv, renamed = recorded_rungs.current_argv(
                    job["codec"], argv, job.get("names_commit", job["history_commit"]),
                    commits[tag])
            except recorded_rungs.UnknownRung as why:
                raise Refusal(f"the {tag} build cannot code {family}: {why} (choose the rungs with "
                              "--preset)") from why
            jobs.append({**{k: v for k, v in job.items()
                            if not k.startswith(("history_", "names_"))},
                         "family": fam, "id": f"{name}/{fam}|{clip}|cbr{rung}",
                         "argv": [f"{{BIN}}/{named}", *argv[1:]],
                         **({"argv_recorded": job["argv"]} if translated or renamed else {}),
                         "binary_source": str(run / "bin" / named), "binary_sha256": digest,
                         "unit": clip, "unit_order": len(jobs),
                         "baseline_id": job["id"], "baseline_run": str(run_dir)})
    return jobs


#: The job fields that make a point's encode (its command, input and windows).
JOB_IDENTITY = ("argv", "input", "frames", "windows", "w", "h", "fps", "kbps", "rung", "keyint",
                "codec", "baseline_id")


def jobs_digest(baseline: str, manifest: dict) -> str:
    """The SHA-256 of every planned point's effective job (JOB_IDENTITY, the binary aside) and
    of the clip file it codes (resolved path and size), for every rung a follow-up may code."""
    templates = templates_of(baseline)
    rows = []
    for (family, kind, clip), ladder in sorted(manifest["ladders"].items()):
        for rung in ladder:
            run_dir, job = templates[(family, kind, clip, rung)]
            source = (run_dir / "stage" / "clips" / f"{clip}.yuv.zst").resolve()
            rows.append([family, kind, {k: (job["argv"][1:] if k == "argv" else
                                            job["id"] if k == "baseline_id" else job.get(k))
                                        for k in JOB_IDENTITY},
                         str(source), source.stat().st_size if source.exists() else None])
    return hashlib.sha256(json.dumps(rows, sort_keys=True).encode()).hexdigest()


def run_manifest(baseline: str, commit: str, a, manifest: dict, builds: dict[str, str]) -> dict:
    """What a run's outcome depends on; a run taken up again must match it."""
    return {"baseline": baseline, "baseline_commit": commit, "date": a.date,
            "limit_pct": a.limit_pct, "builds": builds, "dataset": dataset_tag(),
            "jobs_sha256": jobs_digest(baseline, manifest),
            "picks": {f"{f}|{k}": p for (f, k), p in sorted(manifest["picks"].items())},
            "windows": {"|".join(k): v for k, v in sorted(manifest["windows"].items())}}


def stage_binaries(run: Path, binaries: dict[str, Path], builds: dict[str, str]) -> None:
    """The builds in the run's bin/, as its jobs name them, each checked against its manifest
    hash (a run taken up again lost them to the cleanup)."""
    (run / "bin").mkdir(exist_ok=True)
    for tag, binary in binaries.items():
        target = run / "bin" / f"nanocodec-{tag}"
        if not target.exists():
            shutil.copy2(binary, target)
        if file_sha256(target) != builds[tag]:
            raise Refusal(f"{target} is not the manifest's {tag} build")


def make_run(run: Path, name: str, baseline: str, manifest: dict, binaries: dict[str, Path],
             builds: dict[str, str], commits: dict[str, str | None], record: dict) -> None:
    """The run directory pool_ab's coder and scorer take: the jobs, binaries and clip links."""
    import localscreen
    (run / "stage" / "clips").mkdir(parents=True)
    (run / "series" / localscreen.SERIES).mkdir(parents=True)
    stage_binaries(run, binaries, builds)
    points = {(f, k, c): r for (f, k), by in manifest["picks"].items() for c, r in by.items()}
    jobs = point_jobs(name, run, templates_of(baseline), points, builds, commits)
    for job in jobs:
        link = run / "stage" / "clips" / f"{job['input']}.yuv.zst"
        if not link.exists():
            link.symlink_to((Path(job["baseline_run"]) / "stage" / "clips" /
                             f"{job['input']}.yuv.zst").resolve())
    (run / "jobs.json").write_text(json.dumps(jobs, indent=0) + "\n")
    (run / MANIFEST).write_text(json.dumps(record, indent=1, sort_keys=True) + "\n")


def add_followups(run: Path, name: str, baseline: str, followups: dict,
                  builds: dict[str, str], commits: dict[str, str | None],
                  field: str = "followups") -> None:
    """The follow-up points' jobs added to the run (and its manifest's `field`: "followups",
    coded by every build, or "support", coded by main alone)."""
    jobs = json.loads((run / "jobs.json").read_text())
    known = {j["id"] for j in jobs}
    new = [j for j in point_jobs(name, run, templates_of(baseline), followups, builds, commits)
           if j["id"] not in known]
    for i, job in enumerate(new):
        job["unit_order"] = len(jobs) + i
    (run / "jobs.json").write_text(json.dumps(jobs + new, indent=0) + "\n")
    record = json.loads((run / MANIFEST).read_text())
    if field == "support":  # every round's rungs kept: {key: [rungs]}
        support = {k: support_rungs(v) for k, v in record.get(field, {}).items()}
        for key, rung in followups.items():
            joined = "|".join(key)
            support[joined] = sorted(set(support.get(joined, [])) | {rung})
        record[field] = dict(sorted(support.items()))
    else:
        record[field] = {"|".join(k): r for k, r in sorted(followups.items())}
    (run / MANIFEST).write_text(json.dumps(record, indent=1, sort_keys=True) + "\n")


#: The frame size BOX_MINUTES_PER_1000 was measured at (the pool's, mostly 720p); a larger
#: clip (AOM-CTC's 1080p) counts in proportion to its pixels.
MEASURED_PIXELS = 1280 * 720


def box_minutes(jobs: list[dict]) -> float:
    return sum(BOX_MINUTES_PER_1000.get(j["family"].split("@")[1].split("~")[0], 3.0)
               * j["frames"] / 150 * max(1.0, j["w"] * j["h"] / MEASURED_PIXELS) / 1000
               for j in jobs)


def dataset_tag() -> str:
    """The held-out datasets' identity, naming the box's clip store: the "ours" subset's rated
    set and the held-out VC-1K and AOM-CTC manifests (clip names are unique across the three:
    "ho_*", "vc1k_*" and CTC sequence names)."""
    held = json.loads(HELDOUT.read_text())["datasets"]
    names = [json.loads(SUBSET.read_text())["dataset"],
             *(held[HELDOUT_KEYS[d]]["manifest"] for d in (VC1K, CTC))]
    return hashlib.sha256("|".join(names).encode()).hexdigest()[:12]


def encode_and_score(run: Path, priority: str) -> None:
    """The run's pending encodes on the build box, then its scores. A failure there is no
    verdict: INCOMPLETE's status, never FAIL's. pool_ab stops a box failure with a message
    (SystemExit, status 1); the GPU scorer's command fails with CalledProcessError (pool_ab
    runs it with check=True), and one that cannot start with an OSError: either would
    otherwise reach the CLI as a traceback, status 1, FAIL's (external review 3)."""
    try:
        box_encode_and_score(run, priority)
    except SystemExit as stop:
        if stop.code in (0, None):
            raise
        raise NoVerdict(f"the encodes or scores did not finish: {stop.code}") from stop
    except subprocess.CalledProcessError as failed:
        raise NoVerdict(f"the scorer failed: exit {failed.returncode} from "
                        f"{' '.join(map(str, failed.cmd))}") from failed
    except OSError as failed:
        raise NoVerdict(f"the encodes or scores could not run: {failed}") from failed


def box_encode_and_score(run: Path, priority: str) -> None:
    import pool_ab
    jobs = json.loads((run / "jobs.json").read_text())
    clips = [{"name": j["input"], "width": j["w"], "height": j["h"],
              "frames_available": j["frames"]} for j in {j["input"]: j for j in jobs}.values()]
    pool_ab.encode_on_box(run, clips, LONG_FRAMES,
                          max(MIN_BOX_MINUTES, math.ceil(box_minutes(jobs) * 2 + 4)), priority,
                          store=BOX_STORE.format(dataset=dataset_tag()), justify=JUSTIFY)
    pool_ab.score(run, priority, env=pool_ab.score_env(ROOT, SCORE_INDEX), root=ROOT)


def run_points(run: Path, builds: dict[str, str]) -> dict[str, dict]:
    """{tag: points} of the run's scored points, each bound to its own job's encode
    (`own_encode_points`) and to the manifest build's binary SHA-256 on that encode record.
    A refusal is no verdict."""
    import localscreen
    jobs = {j["id"]: j for j in json.loads((run / "jobs.json").read_text())}
    encodes = {r["id"]: r for r in report.read_jsonl(
        run / "series" / localscreen.SERIES / "encodes.jsonl", report.with_id_in(jobs))
        if report.is_job(r) and "id" in r}
    points = next(iter(own_encode_points(run, jobs, f"{run.name}: ").values()), {})
    out: dict[str, dict] = {tag: {} for tag in builds}
    for pid, p in points.items():
        tag = FAMILY_RE.match(p["family"]).group(2)
        encode = encodes.get(pid, {})
        if encode.get("binary_sha256") != builds.get(tag):
            print(f"{pid}: coded by {str(encode.get('binary_sha256'))[:12]}, not the "
                  f"manifest's {tag} build: left out", flush=True)
            continue
        out[tag][pid] = p
    return out


def stream_identity(run: Path) -> dict:
    """Of the run's streams, how many equal the baseline day's stream of the same point."""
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


def forget_lost_streams(run: Path) -> int:
    """Drop the encode records of a run taken up again whose stream is gone and was never
    scored (a stopped run's streams are removed: `run`'s cleanup, pool_ab.prune_dead_runs),
    so the coder codes them again; returns how many."""
    import localscreen
    series = run / "series" / localscreen.SERIES
    path = series / "encodes.jsonl"
    if not path.exists():
        return 0
    scored = {r["id"] for r in localscreen.read_records(series / "scores.jsonl")
              if perframe.has_scores(r) and "refused" not in r}
    records = localscreen.read_records(path)
    kept = [r for r in records if r.get("id") in scored or
            ("stream" in r and (series / r["stream"]).exists())]
    if len(kept) != len(records):
        path.write_text("".join(json.dumps(r) + "\n" for r in kept))
    return len(records) - len(kept)


def run_dir_of(name: str) -> Path:
    if not RUN_NAME.fullmatch(name):
        raise Refusal(f"a run name is letters, digits, '.', '_' and '-': {name!r}")
    return ROOT / name


def build_commit(text: str | None, binary: Path | None) -> str | None:
    """The full commit a build came from: `text` itself when it names a commit, else the
    build cache directory's COMMIT marker (tools/dev/build_cache.py) when `binary` is a cached
    build; None for any other binary (a hand-made build has no provenance)."""
    candidates = [text] if text and "/" not in text else []
    marker = binary.parent / "COMMIT" if binary is not None else None
    if marker is not None and marker.is_file():
        candidates.append(marker.read_text().strip())
    for name in candidates:
        found = subprocess.run(["git", "rev-parse", "--verify", "--quiet",
                                f"{name}^{{commit}}"], capture_output=True, text=True)
        if found.returncode == 0:
            return found.stdout.strip()
    return None


def provenance(a, binaries: dict[str, Path], builds: dict[str, str]) -> dict:
    """What the run measured: each side as asked, the binary used, its SHA-256 and the commit
    it was built from (a result is bound to commits by these)."""
    main = binaries.get("main")
    return {"candidate": str(a.commit), "candidate_binary": str(binaries["cand"]),
            "candidate_sha256": builds["cand"],
            "candidate_commit": build_commit(str(a.commit), binaries["cand"]),
            "main": str(a.main) if a.main else None,
            "main_binary": str(main) if main else None, "main_sha256": builds.get("main"),
            "main_commit": build_commit(str(a.main), main) if a.main else None,
            "selection": {"codec": a.codec, "preset": a.preset, "all": a.all,
                          "clips": a.clips, "single_key": a.single_key,
                          "dataset": a.dataset}}


def identical_streams(run: Path, builds: dict[str, str]) -> dict[tuple, set[int]]:
    """{(family, kind, clip): rungs} where the latest record of each planned job of the two
    required builds (as run_points binds them: the run's own jobs, the last record wins, its
    binary the manifest build's) is a successful encode, and the two streams are the same. A
    later failed attempt, a record of another build or a job not planned leaves the point
    unproven (2nd external review, 2026-12-05)."""
    import localscreen
    if set(builds) != {"cand", "main"}:
        return {}
    jobs = {j["id"]: j for j in json.loads((run / "jobs.json").read_text())}
    latest: dict[str, dict] = {}
    for r in localscreen.read_records(run / "series" / localscreen.SERIES / "encodes.jsonl"):
        if r.get("id") in jobs:
            latest[r["id"]] = r
    by_point: dict[tuple, dict[str, str]] = defaultdict(dict)
    for job_id, r in latest.items():
        family_part, clip, rate = job_id.split("/", 1)[-1].split("|")
        m = FAMILY_RE.match(family_part)
        tag = m.group(2) if m else None
        if tag not in builds or r.get("binary_sha256") != builds[tag] or \
                r.get("status") != 0 or not r.get("stream_sha256") or \
                not (rate.startswith("cbr") and rate[3:].isdigit()):
            continue
        kind = SINGLE_KEY if m.group(3) else KEYED
        by_point[(m.group(1), kind, clip, int(rate[3:]))][tag] = r["stream_sha256"]
    out: dict[tuple, set[int]] = defaultdict(set)
    for (family, kind, clip, rung), sides in by_point.items():
        if set(sides) == {"cand", "main"} and sides["cand"] == sides["main"]:
            out[(family, kind, clip)].add(rung)
    return out


def expected_keys(baseline: str, codec: str) -> dict[str, dict[str, list[int]]]:
    """{family: {clip: windows}} a complete landing run of `codec` must hold: every clip of
    the fast subset, every preset, both key schedules (the plan of `run --all`)."""
    a = argparse.Namespace(codec=[codec], preset=None, all=True, clips=DEFAULT_CLIPS,
                           single_key=True, date="2000-01-01", dataset=OURS)
    manifest = plan(resolve_baseline(baseline, [codec]), a)
    out: dict[str, dict[str, list[int]]] = defaultdict(dict)
    for (family, kind, clip), windows in manifest["windows"].items():
        out[family_name(family, kind)][clip] = list(windows)
    return dict(out)


def plan_sizes(manifest: dict, templates: dict, builds: int) -> dict[str, dict]:
    """Per dataset (and in all): the first pass's clips, encodes, frames, pixel-frames and
    expected box minutes (`box_minutes`), from the planned jobs the picks code."""
    out: dict[str, dict] = {}
    for (family, kind), by_clip in sorted(manifest["picks"].items()):
        for clip, rung in by_clip.items():
            _run, job = templates[(family, kind, clip, rung)]
            for dataset in (dataset_of(manifest, clip), ALL):
                size = out.setdefault(dataset, {"clips": set(), "encodes": 0, "frames": 0,
                                                "megapixel_frames": 0.0, "box_minutes": 0.0})
                size["clips"].add(clip)
                size["encodes"] += builds
                size["frames"] += builds * job["frames"]
                size["megapixel_frames"] += builds * job["frames"] * job["w"] * job["h"] / 1e6
                size["box_minutes"] += builds * box_minutes([job])
    return {d: {**v, "clips": len(v["clips"])}
            for d, v in sorted(out.items(), key=lambda kv: (kv[0] == ALL, kv[0]))}


def write_json(path: Path, result: dict) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(result, indent=1, default=str) + "\n")


def run(a) -> dict:
    import build_cache
    import pool_ab
    baseline = resolve_baseline(a.baseline, a.codec)
    commit = day_commit(baseline)
    if not a.main and set(chosen_datasets(a)) - CURVE_DATASETS:
        raise Refusal("VC-1K and AOM-CTC have no baseline-day curves: their figure is the "
                      "paired candidate minus main, so pass --main (or --dataset ours)")
    manifest = plan(baseline, a)
    binaries = {"cand": build_cache.binary_arg(a.commit)}
    if a.main:
        binaries["main"] = build_cache.binary_arg(a.main)
    builds = {tag: file_sha256(b) for tag, b in binaries.items()}
    commits = {tag: build_commit(str(a.commit if tag == "cand" else a.main), binary)
               for tag, binary in binaries.items()}
    record = run_manifest(baseline, commit, a, manifest, builds)
    sizes = plan_sizes(manifest, templates_of(baseline), len(builds))
    for dataset, size in sizes.items():
        print(f"plan {DATASET_NAMES[dataset]}: {size['clips']} clips, {size['encodes']} encodes "
              f"({size['frames']} frames, {size['megapixel_frames']:.0f} Mpixel-frames), about "
              f"{size['box_minutes']:.1f} box minutes"
              + ("" if dataset in CURVE_DATASETS or dataset == ALL else
                 "; no baseline-day curves: paired vs main only"), flush=True)
    print("plan: the first pass's encodes on the build box, untimed (then a follow-up rung for "
          "each undecided clip and main-only support rungs where a pair is bounded one way), "
          f"scored on this PC's {'GPU' if localscore.on_gpu() else 'CPUs (libvmaf)'}; $0 beyond "
          "the shared build box", flush=True)
    if a.dry_run:
        return {"plan": {**record, "sizes": sizes}}
    name = a.name or time.strftime(f"%Y%m%d-%H%M%S-{builds['cand'][:12]}")
    run_dir = run_dir_of(name)
    pool_ab.prune_dead_runs(ROOT)
    if (run_dir / MANIFEST).exists():
        kept = json.loads((run_dir / MANIFEST).read_text())
        if {k: v for k, v in kept.items() if k not in ("followups", "support")} != record:
            raise Refusal(f"{run_dir} was made for other builds, baseline, commands, "
                          "dataset, draw or limit: use another --name")
        stage_binaries(run_dir, binaries, builds)
    elif run_dir.exists():
        raise Refusal(f"{run_dir} exists without a manifest: use another --name")
    else:
        make_run(run_dir, name, baseline, manifest, binaries, builds, commits, record)
    (run_dir / pool_ab.OWNER).write_text(f"{os.getpid()}\n")
    about = {**provenance(a, binaries, builds), "baseline": baseline,
             "baseline_commit": commit, "date": a.date,
             "run": str(run_dir), "limit_pct": a.limit_pct,
             "clips": len({c for p in manifest["picks"].values() for c in p}),
             "expected_clips": sum(len(p) for p in manifest["picks"].values())}
    result, base, followups = None, None, {}

    def judged() -> dict:
        sides = {tag: views(side, with_support(manifest, run_dir) if tag == "main" else manifest)
                 for tag, side in run_points(run_dir, builds).items()}
        return judge(base, sides["cand"], manifest, a.limit_pct, sides.get("main"), followups,
                     identical_streams(run_dir, builds))

    try:
        base = views(day_points(baseline, a.codec, manifest), manifest)
        forget_lost_streams(run_dir)
        encode_and_score(run_dir, a.priority)
        result = judged()
        followups = pending_followups(result, manifest)
        if followups:
            print(f"{len(followups)} undecided clips: coding their follow-up rungs", flush=True)
            add_followups(run_dir, name, baseline, followups, builds, commits)
            encode_and_score(run_dir, a.priority)
            result = judged()
        for _ in range(SUPPORT_ROUNDS if "main" in builds else 0):
            main_rungs: dict[tuple, set[int]] = defaultdict(set)
            for (family, kind, clip, _w), curve in views(
                    run_points(run_dir, builds)["main"], with_support(manifest, run_dir)).items():
                main_rungs[(family, kind, clip)].update(p["rung"] for p in curve)
            support = pending_support(result, manifest, main_rungs)
            if not support:
                break
            print(f"{len(support)} clips with a pair bounded one way only: coding main at "
                  "the rung beyond its points", flush=True)
            add_followups(run_dir, name, baseline, support, {"main": builds["main"]},
                          commits, "support")
            encode_and_score(run_dir, a.priority)
            result = judged()
    except NoVerdict as why:
        print(f"no verdict: {why}", flush=True)
        failure = proven_failure(judged if base is not None else None, result)
        if failure is None:
            record_outcome({**about, "verdict": INCOMPLETE, "cause": str(why),
                            "judged_clips": result["judged_clips"] if result else 0,
                            "families": {}})
            raise
        result = failure
        result["cause"] = f"incomplete, but a failure is proven on what was scored: {why}"
    finally:
        if not a.keep_streams:
            shutil.rmtree(run_dir / "series" / "pc" / "streams", ignore_errors=True)
            shutil.rmtree(run_dir / "bin", ignore_errors=True)
        (run_dir / pool_ab.OWNER).unlink(missing_ok=True)
    result.update(about, streams=stream_identity(run_dir))
    record_outcome(result)
    return result


def proven_failure(judged, earlier: dict | None) -> dict | None:
    """After an interrupted encode or scoring pass: the FAIL proven by every valid point
    scored so far (an interrupted pass's partial scores included, external review 3), else
    by an earlier pass's judgement; None when no FAIL is proven (the verdict is then
    INCOMPLETE)."""
    if judged is not None:
        try:
            partial = judged()
        except NoVerdict as why:
            print(f"the partial scores cannot be judged: {why}", flush=True)
        else:
            if partial["verdict"] == FAIL:
                return partial
    return earlier if earlier is not None and earlier["verdict"] == FAIL else None


def record_outcome(result: dict) -> None:
    """Every run's outcome, appended (a later run never replaces an adverse one)."""
    LEDGER.parent.mkdir(parents=True, exist_ok=True)
    retention.ensure_entry_marker(LEDGER.parent)
    with open(LEDGER, "a") as out:
        out.write(json.dumps({
            "when": datetime.datetime.now(datetime.timezone.utc).isoformat(timespec="seconds"),
            **{k: result.get(k) for k in ("verdict", "candidate", "candidate_sha256", "main",
                                          "baseline", "baseline_commit", "date", "limit_pct",
                                          "expected_clips", "judged_clips", "run", "cause")},
            "families": {f: {"verdict": v["verdict"], "over_limit": v["over_limit"],
                             "not_judged": v["not_judged"],
                             "main_missing": v.get("main_missing", []),
                             "datasets": {d: {k: s[k] for k in ("clips", "paired",
                                                                 "paired_clips")}
                                          for d, s in v.get("datasets", {}).items()}}
                         for f, v in result["families"].items()}}) + "\n")


def finite_pct(text: str) -> float:
    value = float(text)
    if not math.isfinite(value) or value < 0:
        raise argparse.ArgumentTypeError(f"a finite non-negative %, not {text}")
    return value


def parser() -> argparse.ArgumentParser:
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawTextHelpFormatter)
    sub = p.add_subparsers(dest="command", required=True)
    r = sub.add_parser("run", help="code one point per clip with a build and judge it")
    r.add_argument("--commit", required=True, help="a binary, or a commit (binary_for.sh)")
    r.add_argument("--main", help="main's binary or commit: coded at the same points (paired)")
    r.add_argument("--name", help="the run's name (taken up again when its manifest matches)")
    r.add_argument("--priority", choices=("landing", "research"), default="landing")
    r.add_argument("--keep-streams", action="store_true")
    r.add_argument("--dry-run", action="store_true", help="print the plan only")
    r.add_argument("--dataset", choices=(*DATASETS, ALL), default=ALL,
                   help="the held-out datasets coded (default all; VC-1K and AOM-CTC need "
                        "--main: they have no baseline-day curves)")
    y = sub.add_parser("replay", help="a stored history day's points as the candidate (free)")
    y.add_argument("--day", required=True)
    y.add_argument("--main-day")
    c = sub.add_parser("calibrate", help="one point against the full-curve BD-J; false alarms")
    c.add_argument("--day", required=True)
    c.add_argument("--dates", type=int, default=60, help="draw seeds replayed (false alarms)")
    for q in (y, c):  # the stored history days hold "ours" only
        q.set_defaults(dataset=OURS)
    for q in (r, y, c):
        q.add_argument("--baseline", default=BEST_RELEASED_DAY,
                       help=f"a day, latest or release (default {BEST_RELEASED_DAY})")
        q.add_argument("--codec", action="append")
        q.add_argument("--preset", action="append")
        q.add_argument("--clips", type=int, default=DEFAULT_CLIPS,
                       help="clips drawn from each dataset's held-out subset")
        q.add_argument("--all", action="store_true",
                       help="every held-out clip of each dataset (ours 30, VC-1K 14, CTC 9)")
        q.add_argument("--date", default=datetime.datetime.now(datetime.timezone.utc)
                       .strftime("%Y-%m-%d"), help="the draw's seed (default today, UTC)")
        q.add_argument("--limit-pct", type=finite_pct, default=LIMIT_PCT,
                       help=f"the per-clip limit, J %% (default {LIMIT_PCT:g})")
        q.add_argument("--no-single-key", dest="single_key", action="store_false",
                       help="leave out the single-key (~k600) families")
        q.add_argument("--json", type=Path)
    e = sub.add_parser("expected", help="the families, clips and windows a complete --all run "
                       "of one codec holds (JSON)")
    e.add_argument("--codec", required=True)
    e.add_argument("--baseline", required=True)
    return p


def main(argv: list[str] | None = None) -> int:
    a = parser().parse_args(argv)
    if a.command == "expected":
        print(json.dumps(expected_keys(a.baseline, a.codec), sort_keys=True))
        return 0
    if a.clips < 1:
        raise Refusal("--clips must be at least 1")
    try:
        return run_command(a)
    except NoVerdict as why:
        print(f"{INCOMPLETE}: {why}", flush=True)
        return EXIT[INCOMPLETE]


def run_command(a) -> int:
    if a.command == "calibrate":
        result = calibrate(a)
        print(describe_calibration(result))
        status = 0
    else:
        result = run(a) if a.command == "run" else replay(a)
        if "plan" in result:
            print(json.dumps(result, indent=1))
            status = 0
        else:
            print(describe(result))
            if "streams" in result:
                s = result["streams"]
                print(f"\nstreams identical to the baseline day's: {s['identical']} of "
                      f"{s['coded']}")
            status = EXIT[result["verdict"]]
    if a.json:
        write_json(a.json, result)
    return status


if __name__ == "__main__":
    raise SystemExit(main())
