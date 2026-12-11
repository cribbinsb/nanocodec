"""The history page's data for the local benchmark preview (tools/bench/preview.py).

One frame per day's build, from the BP-4 history report of each timing machine (procedure
section 14; tools/bench/report.py over the history run), `<reports>/history-<machine>.json`.
That one report holds every day's builds as families `nanocodec-<codec>@<preset>~<day>`
(a key every 150 frames) and `nanocodec-<codec>@<preset>~<day>~k600` (one key in 600 frames),
the reference encoders and the zero line, timed on the same machines and at the same half load
as the main pages. The key-every-150 families and the references share the report's common set;
the single-key families are on their own long-source clips (report.py `OWN_CLIP_ROWS`).

    <reports>/history-<machine>.json     the report stage's JSON, one per timing machine
    <days>                               [{day, commit, full, codecs}]: each day's build; a day
                                         it does not list is the report's own `nanocodec`
                                         build (the BP-4 benchmark build)
    <reports>/history-full-<set>-<machine>.json   a history run of chosen days on a whole results
                                         dataset (`CLIP_SETS`: ours, VC-1K, AOM-CTC), the same
                                         families and references; shown beside the fast subset

Every figure is the report's: each family's headline BD-J (its `bd`: the common set, or its own
clips for a single-key family; `clips` is the clips it averages, each clip's windows averaged
once) with its interval and speed, the references' the same way from the same report, and each
day's compliance as the worst over our families.
"""

from __future__ import annotations

import functools
import json
import math
import re
import subprocess
import statistics
from pathlib import Path

import report
from nceval import buildinfo  # importable once report has put eval/ on the path

DEFAULT_DAYS = Path.home() / "nanocodec-data" / "bench" / "bp4-prep" / "history" / "days-bp4.json"
#: The earlier history page's captions (per day: summary, structural landings, per-codec
#: items). Only the structural landings are reused: the per-codec items quote figures of the
#: withdrawn procedure.
DEFAULT_CAPTIONS = Path.home() / "nanocodec-data" / "work" / "history-anim" / "captions-draft.json"
DATA_NAME = "history.json"
#: The history reports' name in the main reports directory (`history-<machine>.json`).
REPORT_NAME = "history"
OWN_PREFIX = "nanocodec-"
OWN_BINARY = "nanocodec"
#: A history family: codec, preset, day and the key-interval variant (none: a key every 150).
HISTORY_FAMILY = re.compile(r"^nanocodec-(\w+)@(\w+)~(\d{4}-\d{2}-\d{2})(?:~(\w+))?$")
#: The benchmark build's own families (no day): the main run on the history clips.
BENCHMARK_FAMILY = re.compile(r"^nanocodec-\w+@\w+$")
#: The key-interval variants (procedure section 14, long windows), the primary first.
KEYS = {
    "k150": "a key every 150 frames",
    "k600": "one key in 600 frames",
}
PRIMARY_KEY = "k150"
COMMIT_SHOWN = 9
#: Procedure section 14, V17: on the current build, every family's subset-minus-full BD-J
#: offset lies within this many points of the median offset, with the same front membership.
#: Owner decision 2026-11-27: a failure no longer withdraws the graph; it is shown with the
#: failed check beside it (read it for the trend across days, not the level).
TRACKING_LIMIT = 1.0
#: The full set the history subset is checked against: the "ours" report of the same machine.
FULL_REPORT = "ours"
#: The clip sets a history frame list can be read on: the fast subset (every day, the report
#: above) and, for the days measured on them, the three results datasets whole
#: (`history-full-<set>-<machine>.json`; owner, 2026-12-11: "record and publish history points
#: for those 3 days" on every dataset). The fast subset is the primary set.
FAST_SET = "fast"
FULL_SET_REPORT = "history-full-{}"
CLIP_SETS = {
    FAST_SET: "fast subset (30 clips of \"ours\"), every day",
    "ours": "\"ours\" held-out set, 97 clips",
    "vc1k": "VC-1K, all 100 clips (its 9 in-sample clips included)",
    "aomctc": "AOM-CTC, 34 clips (its 12 low-delay clips are in-sample)",
}
DROP_SUFFIX = "+drop"
BENCHMARK_CAPTION = "The BP-4 benchmark build: the build the main results pages measure."
#: The day the BP-4 benchmark build (0.6.0, 23c962d8b) was measured: its frame's day on a whole
#: dataset, where every other frame is a listed day (the record's runs, 2026-11-26).
BENCHMARK_DAY = "2026-11-26"

NOTES = (
    "CBR only, strict buffer (bound 1.0), the first key frame's lookahead off. Builds from "
    "before --strict-buffer (2026-11-22) set the bound with rate.recode_overflow=1.0. The "
    "history run's CBR series starts with the 2026-11-09 build (CBR rate control first landed "
    "on 2026-11-07).",
    "Timed like the main pages: the same bare-metal machines, at half load, with each day's "
    "build compiled for that machine. The machine selector switches between the x86 and Arm "
    "reports.",
    "Every BD-J of the primary series, ours and the references', is over the report's common "
    "set: the history clips on which every family with a key every 150 frames, of every day, "
    "has well-formed curves; each clip counts once, its 150- and 600-frame windows averaged. "
    "The single-key families (one key in 600 frames) are coded only on the long-source clips, "
    "so they are shown on those clips, their own set, and do not define the common set. The "
    "clip count is in each frame's heading.",
    "Key interval: a key every 150 frames is the primary series; one key in 600 frames is the "
    "long-window view of key-frame and start-up behaviour (procedure section 14). The BP-4 "
    "benchmark build's single-key run is its own frame of that view (its key-every-150 frame "
    "is the main run on the same clips).",
    "References: the fixed builds of the same report, drawn as the same points on every frame, "
    "with their own front.",
    "Compliance is each frame's worst over our families. AV2 key-frame positions are unchecked.",
)


def read_json(path: Path):
    return json.loads(path.read_text()) if path.is_file() else None


def point(row: dict) -> dict:
    """A family's common-set BD-J with its interval, and its speed."""
    j = (row.get("bd") or {}).get("j") or {}
    return {"j": j.get("mean"), "low": j.get("low"), "high": j.get("high"),
            "speed": row.get("speed_mpix_per_cpu_s"), "clips": row.get("clips")}


def dig(record: dict | None, *keys):
    for key in keys:
        record = record.get(key) if isinstance(record, dict) else None
    return record


def compliance(families: dict) -> list[dict]:
    """The day's compliance: the worst of each figure over our families, as labelled rows."""
    ours = [row["compliance"] for f, row in families.items()
            if f.startswith(OWN_PREFIX) and row.get("compliance")]

    def worst(*keys):
        values = [v for v in (dig(c, *keys) for c in ours) if isinstance(v, (int, float))]
        return max(values) if values else None

    def lowest(*keys):
        values = [v for v in (dig(c, *keys) for c in ours) if isinstance(v, (int, float))]
        return min(values) if values else None

    rows = [
        ("worst buffer peak at its own rate", worst("own_rate", "worst_peak_buffers"), "{:.3f} buffers"),
        ("worst buffer peak at the target rate", worst("target_rate", "worst_peak_buffers"), "{:.3f} buffers"),
        ("largest share of points over 1.0 buffers (own rate)", worst("own_rate", "share_points_over_1"), "{:.2%}"),
        ("largest share of points over 1.0 buffers (target rate)", worst("target_rate", "share_points_over_1"), "{:.2%}"),
        ("achieved / target rate, lowest family mean", lowest("mean_rate_over_target"), "{:.3f}"),
        ("achieved / target rate, highest family mean", worst("mean_rate_over_target"), "{:.3f}"),
    ]
    return [{"label": label, "value": form.format(value)} for label, value, form in rows
            if value is not None]


def by_day(families: dict, listed: set[str],
           benchmark_day: str | None = None) -> dict[tuple[str, str], dict[str, dict]]:
    """Our history families grouped by (key variant, day): {"<codec>@<preset>": row}. The
    benchmark build's own families (`nanocodec-<codec>@<preset>`, from the main run on the
    history clips, primary key interval) are the primary frame of the benchmark build's day:
    the newest day the days file does not list (`listed`), since a listed day is a dated
    build of its own (a release day after the benchmark build, 2026-11-27, keeps its frame)."""
    days: dict[tuple[str, str], dict[str, dict]] = {}
    benchmark: dict[str, dict] = {}
    for family, row in families.items():
        if not row.get("clips"):
            continue
        match = HISTORY_FAMILY.match(family)
        if match:
            codec, preset, day, variant = match.groups()
            days.setdefault((variant or PRIMARY_KEY, day), {})[f"{codec}@{preset}"] = row
        elif BENCHMARK_FAMILY.match(family):
            benchmark[family.removeprefix(OWN_PREFIX)] = row
    unlisted = [day for _, day in days if day not in listed]
    if benchmark and (unlisted or benchmark_day):
        days[(PRIMARY_KEY, max(unlisted) if unlisted else benchmark_day)] = benchmark
    return days


@functools.cache
def release_bases() -> dict[str, str]:
    """{full commit: "nanocodec X.Y.Z"} for each release whose code is that commit: a release
    tag `vX.Y.Z` names the release commit, one commit on its base that changes only the version
    files (tools/release/release.py), so the base's build is that release's code."""
    repo = Path(__file__).resolve().parents[2]
    tags = subprocess.run(["git", "-C", str(repo), "tag", "-l", "v[0-9]*"], capture_output=True,
                          text=True, check=False).stdout.split()
    out = {}
    for tag in tags:
        base = subprocess.run(["git", "-C", str(repo), "rev-parse", "-q", "--verify",
                               f"{tag}^{{commit}}~1"], capture_output=True, text=True,
                              check=False).stdout.strip()
        if base:
            out[base] = f"nanocodec {tag[1:]}"
    return out


def shown_version(commit: str, version: str | None, build: str) -> str | None:
    """The version the pages name for a build of ours: the release whose code it is (its
    commit is a release's base), else its package version, except for a build its record calls
    "not a release" (a history day's build keeps the last release's package version, which
    would name a release it is not: owner, 2026-12-11)."""
    released = next((v for base, v in release_bases().items()
                     if commit and base.startswith(commit)), None)
    if released:
        return released
    return None if "not a release" in (build or "") else version


def versions(report: dict) -> dict[str, str]:
    """Each of our builds' version ("nanocodec X.Y.Z") by its full commit, from the report's
    provenance (every day's build is one of its encoders: tools/bench/history_stage.py)."""
    found = {}
    for name, encoder in (dig(report, "provenance", "encoders") or {}).items():
        version = shown_version(encoder.get("commit") or "",
                                buildinfo.version_name(encoder.get("version") or ""),
                                encoder.get("build") or "")
        if (name == OWN_BINARY or name.startswith(OWN_PREFIX)) and version and encoder.get("commit"):
            found[encoder["commit"]] = version
    return found


def version_of(commit: str, known: dict[str, str]) -> str | None:
    """The version of the build at `commit` (full, or abbreviated where only that is
    recorded): an exact match, else the one commit it abbreviates; None when no build or
    more than one matches (the page then says "version not recorded")."""
    if commit in known:
        return known[commit]
    matches = [version for full, version in known.items() if full.startswith(commit)]
    return matches[0] if commit and len(matches) == 1 else None


def frame(day: str, rows: dict[str, dict], build: dict, captions: dict, finite,
          known: dict[str, str]) -> dict:
    """One day's frame at one key interval; `known`: versions by full commit (a frame whose build
    has none recorded has no version, and the page says "version not recorded")."""
    rungs: dict[str, list[str]] = {}
    for key in rows:
        codec, _, preset = key.partition("@")
        rungs.setdefault(codec, []).append(preset)
    version = version_of(build.get("full") or build["commit"], known)
    return {
        "id": day, "label": build.get("label", day), "tick": day[5:],
        "commit": build["commit"][:COMMIT_SHOWN], **({"version": version} if version else {}),
        "codecs": sorted(rungs),
        "rungs": rungs, "caption": list(build.get("caption") or [])
        + list((captions.get(day) or {}).get("structural") or []),
        "view": finite({"clips": max(r["clips"] for r in rows.values()),
                        "values": {k: point(r) for k, r in rows.items()},
                        "compliance": compliance({OWN_PREFIX + k: r for k, r in rows.items()})}),
    }


def references(families: dict, describe, finite) -> dict:
    """The reference encoders as fixed points, from the same report and the same common set
    (the +drop rows, on their own clips, and the metric-tuned twins are not drawn)."""
    shown = {f: row for f, row in families.items()
             if not f.startswith(OWN_PREFIX) and row.get("clips")
             and not describe(f)["drop"] and not describe(f)["metric_tuned"]}
    return finite({f: point(row) | {k: describe(f)[k] for k in ("label", "owner")}
                   for f, row in shown.items()})


def machine_view(report: dict, machine: str, builds: dict[str, dict], captions: dict,
                 describe, finite, source: Path, benchmark_day: str | None = None) -> dict:
    """One machine's history: a frame list per key interval, oldest first, and the references."""
    body = report["series"][machine]
    families = body["families"]
    own = dig(report, "provenance", "encoders", OWN_BINARY) or {}
    # The benchmark build is a day's build like the others (the newest the history coded):
    # labelled by its day, with what it is in the caption.
    benchmark = {"commit": own.get("commit") or "", "caption": [BENCHMARK_CAPTION]}
    known = versions(report)
    series = {key: [frame(day, rows, builds.get(day, benchmark), captions, finite, known)
                    for (variant, day), rows in sorted(by_day(families, set(builds), benchmark_day).items(),
                                                       key=lambda item: item[0][1])
                    if variant == key]
              for key in KEYS}
    return {
        "source": source.name, "procedure": dig(report, "provenance", "procedure", "report"),
        "view_clips": body["view_clips"], "common_clips": body["common_clips"],
        "zero_line": body["zero_line"], "series": series,
        "references": references(families, describe, finite),
    }


#: Points of the speed grid a front comparison averages over.
FRONT_GRID = 200


def pareto(points: list[tuple[float, float]]) -> list[tuple[float, float]]:
    """The (ln speed, BD-J) points no other point beats on both, slowest first."""
    kept, best = [], math.inf
    for x, j in sorted(points, key=lambda p: -p[0]):
        if j < best:
            kept.append((x, j))
            best = j
    return sorted(kept)


def front_at(front: list[tuple[float, float]], x: float) -> float:
    """The front's BD-J at ln speed `x`, linear between its points."""
    for (x0, j0), (x1, j1) in zip(front, front[1:]):
        if x0 <= x <= x1:
            return j0 + (j1 - j0) * (x - x0) / (x1 - x0) if x1 > x0 else min(j0, j1)
    return front[0][1] if x <= front[0][0] else front[-1][1]


def front_comparison(frames: list[dict]) -> dict:
    """Per codec, each frame's front of its presets (BD-J against log speed) averaged over the
    speed range every frame's front covers: the one figure that says which day's speed-quality
    front is best (lower is better). Codecs some frame lacks, or with no shared range, are left
    out; `mean` is over the codecs compared."""
    codecs: dict[str, dict] = {}
    for codec in sorted({c for f in frames for c in f["codecs"]}):
        fronts = {}
        for f in frames:
            pts = [(math.log(v["speed"]), v["j"]) for k, v in f["view"]["values"].items()
                   if k.split("@")[0] == codec and v.get("j") is not None and v.get("speed")]
            if pts:
                fronts[f["id"]] = pareto(pts)
        if len(fronts) < len(frames):
            continue
        lo = max(fr[0][0] for fr in fronts.values())
        hi = min(fr[-1][0] for fr in fronts.values())
        if hi <= lo:
            continue
        xs = [lo + (hi - lo) * i / FRONT_GRID for i in range(FRONT_GRID + 1)]
        codecs[codec] = {"speed_range": [math.exp(lo), math.exp(hi)],
                         "j": {d: sum(front_at(fr, x) for x in xs) / len(xs)
                               for d, fr in fronts.items()}}
    days = [f["id"] for f in frames]
    mean = {d: sum(c["j"][d] for c in codecs.values()) / len(codecs) for d in days} if codecs else {}
    return {"days": days, "codecs": codecs, "mean": mean}


def as_day(families: dict, day: str | None) -> dict:
    """The history report's families with `day`'s build standing for ours (its suffix taken
    off, the benchmark build's own families left out): the build the full report measures, when
    that is a history day's (the main pages from a history point, 2026-12-11)."""
    if day is None:
        return families
    suffix = "~" + day
    return {f.removesuffix(suffix): row for f, row in families.items()
            if f.endswith(suffix) or not f.startswith(OWN_PREFIX)}


def tracking_check(history: dict, full: dict, day: str | None = None) -> dict:
    """V17 over the families both reports hold for the current build (the full report's own
    build: the benchmark build's own families, or `day`'s, and the references; not the earlier
    days, not the +drop rows, which are on their own clips): each one's subset-minus-full BD-J
    offset against the median offset, and the front membership among them."""
    families, full_families = as_day(history["families"], day), full["families"]
    offsets = {f: row["bd"]["j"]["mean"] - full_families[f]["bd"]["j"]["mean"]
               for f, row in families.items()
               if not HISTORY_FAMILY.match(f) and not f.endswith(DROP_SUFFIX) and row.get("clips")
               and (full_families.get(f) or {}).get("clips")}
    median = statistics.median(offsets.values())
    outside = {f: o for f, o in offsets.items() if abs(o - median) > TRACKING_LIMIT}
    # Each report's own front also holds families the other lacks (the earlier days' builds in
    # the history report), which can push current families off it; compare fronts drawn over
    # the shared families alone.
    shared = set(offsets)
    front = report.front({f: r for f, r in families.items() if f in shared})
    full_front = report.front({f: r for f, r in full_families.items() if f in shared})
    return {"families": len(offsets), "median_offset": median, "limit": TRACKING_LIMIT,
            "outside": dict(sorted(outside.items())), "offsets": dict(sorted(offsets.items())),
            "front_same": front == full_front, "passed": not outside and front == full_front,
            "subset_clips": history["common_clips"], "full_clips": full["common_clips"]}


def history_data(reports: Path, days_path: Path, captions_path: Path, machines: list[str],
                 shared: dict, describe, finite, report_path) -> dict:
    """The history page's data from each machine's history report found under `reports`;
    `shared` is the preview's name and the machines of its selector."""
    builds = {d["day"]: d for d in read_json(days_path) or []}
    captions = read_json(captions_path) or {}
    views, missing = {}, []
    set_views: dict[str, dict] = {}
    for clip_set in CLIP_SETS:
        if clip_set == FAST_SET:
            continue
        for machine in machines:
            path = report_path(reports, FULL_SET_REPORT.format(clip_set), machine)
            report = read_json(path)
            if report is not None:  # a set not measured is not offered (no "missing" entry)
                view = machine_view(report, machine, builds, captions, describe, finite, path,
                                    BENCHMARK_DAY)
                view["front_comparison"] = finite(front_comparison(view["series"][PRIMARY_KEY]))
                set_views.setdefault(clip_set, {})[machine] = view
    for machine in machines:
        path = report_path(reports, REPORT_NAME, machine)
        report = read_json(path)
        if report is None:
            missing.append(path.name)  # published: the file name, never a local path
            continue
        full = read_json(report_path(reports, FULL_REPORT, machine))
        own = (dig(full, "provenance", "encoders", OWN_BINARY) or {}).get("commit") or ""
        day = next((d for d, b in builds.items() if own and (b.get("full") or "") == own), None)
        check = full and tracking_check(report["series"][machine], full["series"][machine], day)
        views[machine] = machine_view(report, machine, builds, captions, describe, finite, path)
        views[machine]["tracking_check"] = check and finite(check)
    sets = {k: v for k, v in CLIP_SETS.items() if k == FAST_SET or k in set_views}
    return shared | {"keys": KEYS, "primary_key": PRIMARY_KEY, "notes": list(NOTES),
                     "views": views, "missing": missing, "clip_sets": sets,
                     "fast_set": FAST_SET, "set_views": set_views}
