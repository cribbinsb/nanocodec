#!/usr/bin/env python3
"""The BP-3 results pages: the benchmark reports as the results site's data, and a local preview.

    python3 tools/bench/preview.py --out /abs/dir     # every report found under --bench

Reads the report stage's `report.json` of each dataset and rate mode (tools/bench/report.py;
docs/benchmark-procedure.md sections 8-9) and writes one data file, `results/data/bp3.json`,
that the pages in tools/bench/pages/ render with the results site's own chart, table and
style code (web/results/chart.js, common.js, frontier.js, domain.js, site.css), copied beside
them. Nothing is measured, averaged or rounded here: every figure is a report's, and a report
that is not there yet is listed as missing, so a later run of the same command adds it.

The output is a local, self-contained directory (no clip, frame or stream; numbers only). It
is an internal preview: nothing here publishes, and the pages say so (section 8: nothing is
published at the interim phase).
"""

from __future__ import annotations

import argparse
import json
import math
import re
import shutil
import subprocess
from dataclasses import dataclass
from pathlib import Path

import preview_history

REPO = Path(__file__).resolve().parents[2]
PAGES = REPO / "tools" / "bench" / "pages"
SITE = REPO / "web" / "results"
PROCEDURE_DOC = REPO / "docs" / "benchmark-procedure.md"
PROCEDURE_VERSION = re.compile(r"^# Benchmark procedure \((BP-[\d.]+),")
DEFAULT_BENCH = Path.home() / "nanocodec-data" / "bench"
#: The results site's own modules and styles the pages use unchanged.
SHARED_ASSETS = ("chart.js", "common.js", "domain.js", "frontier.js", "site.css")
ROOT_ASSETS = ("site-header.css", "icon.svg")
DATA_NAME = "bp3.json"
PREVIEW = "Internal preview — not published"
#: The procedure version of a report that records none (the reports of 2026-11-24, before
#: report.json had a provenance block, were made at BP-3.11; their run manifests carry only
#: the commits their encodes were staged at).
UNRECORDED_PROCEDURE = "BP-3.11"
#: What the pages add beside that version: the current procedure keeps those runs' conditions.
UNRECORDED_NOTE = ("The reports were made at BP-3.11; the procedure's later versions to "
                   "{current} keep these runs' conditions as run (its change log), and add "
                   "compliance measures these reports do not have.")

CODEC_ORDER = ("h264", "hevc", "vvc", "av1", "vp9", "av2")
CODEC_NAMES = {"h264": "H.264", "hevc": "HEVC", "vvc": "VVC", "av1": "AV1", "vp9": "VP9",
               "av2": "AV2"}
OWN_PREFIX = "nanocodec-"
TUNE_SEPARATOR = "~"
DROP_SUFFIX = "+drop"
#: Reference families (procedure section 3): name prefix, project, codec, label pattern.
REFERENCES = (
    ("x264-", "x264", "h264", "x264 {}"),
    ("x265-", "x265", "hevc", "x265 {}"),
    ("svtav1-m", "SVT-AV1", "av1", "SVT-AV1 M{}"),
    ("libaom-av1-cpu", "libaom", "av1", "libaom rt {}"),
    ("libvpx-vp9-cpu", "libvpx", "vp9", "libvpx VP9 rt {}"),
    ("kvazaar-", "Kvazaar", "hevc", "Kvazaar {}"),
    ("vvenc-", "VVenC", "vvc", "VVenC low delay {}"),
    ("openh264-", "openh264", "h264", "openh264 {}"),
)
#: The metric-oriented tunes (section 3's PSNR and SSIM twins); openh264's ~cabac and ~aq
#: twins are other configurations, not metric tunes.
METRIC_TUNES = ("psnr", "ssim")
#: The report's metric keys, in the pages' order (J first: the composite).
METRICS = ("j", "psnr_yuv", "vmaf_v1", "ms_ssim")
#: The timing series' machines (procedure section 2): the short name and how it is timed.
MACHINES = {
    "c8i": ("c8i.2xlarge (Intel Granite Rapids)",
            "AWS c8i.2xlarge (Intel Granite Rapids, 8 vCPU), one encode at a time on vCPU 1"),
    "c8g": ("c8g.2xlarge (Graviton 4)",
            "AWS c8g.2xlarge (Graviton 4), one encode at a time on one core"),
}
MODES = {"cbr": "CBR", "qp": "Fixed QP"}


@dataclass(frozen=True)
class Dataset:
    """A dataset of procedure section 4, as the pages name it."""
    key: str
    name: str
    about: str


DATASETS = (
    Dataset("ours", "\"ours\" held-out set",
            "the project's held-out clips (eval/clipset/heldout_2026-11-23b.manifest.json)"),
    Dataset("vc1k", "VC-1K", "phone video calls from Meta's VC-1K dataset (CC BY-NC 4.0); "
                             "numbers only"),
    Dataset("aomctc", "AOM-CTC", "the AOM common test conditions' sequences "
                                 "(eval/clipset/aomctc_bp3.manifest.json), A2 included"),
)
#: Below this share of the view's clips, the common set is too thin to lead with: the pages
#: open on each family's own anchor-valid clips and say so (owner, 2026-11-24: AOM-CTC CBR,
#: 9 of 34).
THIN_COMMON_SHARE = 0.4
#: The build record of the binaries a run used (tools/anchors/build_anchors.sh --opt and
#: tools/dev/pgo_build.sh write it; procedure section 3): BUILD.json (ours), build-flags.json
#: and SHA256SUMS (the references).
DEFAULT_BUILD_STORE = Path.home() / "nanocodec-data" / "anchors" / "x86_64-opt-bp3"
OWN_BINARY = "nanocodec"
#: The reference encoders: the name shown, its entry in build-flags.json's `tools`, and the
#: programs of it a run manifest hashes.
REFERENCE_BUILDS = (
    ("x264", "x264", ("x264",)),
    ("x265", "x265", ("x265",)),
    ("SVT-AV1", "svtav1", ("SvtAv1EncApp",)),
    ("libaom", "libaom", ("aomenc", "svc_encoder_rtc")),
    ("libvpx", "libvpx", ("vpxenc",)),
    ("Kvazaar", "kvazaar", ("kvazaar",)),
    ("VVenC", "vvenc", ("vvencFFapp",)),
    ("openh264", "openh264", ("openh264-harness",)),
)
COMMIT_SHOWN = 9
SET_COMMON = "common"
SET_OWN = "own"


def report_path(bench: Path, dataset: str, mode: str, series: str) -> Path:
    return bench / f"bp3-{dataset}-{mode}-{series}-report" / "report.json"


def procedure_version() -> str:
    """The procedure's version, from the document's own title."""
    match = PROCEDURE_VERSION.match(PROCEDURE_DOC.read_text().splitlines()[0])
    if not match:
        raise ValueError(f"{PROCEDURE_DOC}: no version in the title")
    return match.group(1)


def describe(family: str) -> dict:
    """Owner, codec, preset, tune and label of a report family."""
    drop = family.endswith(DROP_SUFFIX)
    base, _, tune = family.removesuffix(DROP_SUFFIX).partition(TUNE_SEPARATOR)
    suffix = (f" {TUNE_SEPARATOR}{tune}" if tune else "") + (f" {DROP_SUFFIX}" if drop else "")
    if base.startswith(OWN_PREFIX):
        codec, _, preset = base.removeprefix(OWN_PREFIX).partition("@")
        return {"owner": "nanocodec", "codec": codec, "preset": preset.capitalize(), "tune": tune,
                "drop": drop, "ours": True, "metric_tuned": False,
                "label": f"nanocodec {CODEC_NAMES[codec]} {preset.capitalize()}{suffix}"}
    for prefix, owner, codec, pattern in REFERENCES:
        if base.startswith(prefix):
            preset = base.removeprefix(prefix)
            return {"owner": owner, "codec": codec, "preset": preset, "tune": tune, "drop": drop,
                    "ours": False, "metric_tuned": tune in METRIC_TUNES,
                    "label": pattern.format(preset) + suffix}
    raise ValueError(f"unknown family {family!r}")


def finite(value):
    """A report value for JSON: NaN and infinities (no clips to average) become null."""
    if isinstance(value, float) and not math.isfinite(value):
        return None
    if isinstance(value, dict):
        return {k: finite(v) for k, v in value.items()}
    if isinstance(value, list):
        return [finite(v) for v in value]
    return value


def family_values(row: dict, dropped: dict) -> dict:
    """One family's figures in a view: both clip sets' BDs, speed, compliance, lost clips."""
    return finite({
        SET_COMMON: row["bd"], SET_OWN: row["bd_own_set"],
        "clips": row["clips"], "own_clips": row["own_clips"], "lost": len(row["missing"]),
        "headline_set": row["headline_set"],
        "speed": row["speed_mpix_per_cpu_s"], "speed_raw": row["speed_raw_mpix_per_cpu_s"],
        "speed_clips": row["speed_clips"],
        "compliance": row["compliance"], "exclusion_check": row["exclusion_check"],
        "envelope_dropped": dropped,
    })


def same_streams(families: dict) -> dict[str, str]:
    """Tune twins this report measured identically, every BD mean on both clip sets and both
    clip counts: {twin: kept}. Section 3: two twins that are the same encoder are shown once.
    The bootstrap intervals are not compared: each family draws its own resamples."""
    def figures(row):
        means = [row[clip_set][m]["mean"] for clip_set in ("bd", "bd_own_set") for m in METRICS]
        return json.dumps([means, row["clips"], row["own_clips"]])
    kept: dict[tuple[str, str], str] = {}
    twins = {}
    for family in sorted(families):
        base = family.removesuffix(DROP_SUFFIX).partition(TUNE_SEPARATOR)[0]
        first = kept.setdefault((base, figures(families[family])), family)
        if first != family:
            twins[family] = first
    return twins


def read_json(path: Path) -> dict:
    return json.loads(path.read_text()) if path.is_file() else {}


def commit_date(commit: str) -> str | None:
    """A commit's date in UTC as git records it, or None where this checkout lacks it."""
    shown = subprocess.run(
        ["git", "-C", str(REPO), "show", "-s", "--date=format-local:%Y-%m-%d %H:%M UTC",
         "--format=%cd", commit], capture_output=True, text=True, env={"TZ": "UTC"}, check=False)
    return shown.stdout.strip() or None


def build_identity(manifests: list[dict], store: Path, checked: dict | None = None) -> dict:
    """The builds a report's runs coded with, from the build record whose SHA-256s equal the
    run manifests' (never from a name): ours (commit, its date, version, how it was built)
    and each reference encoder (pinned ref and commit, LTO, PGO). A binary the record does
    not hold with that hash is None: the pages print it as not recorded."""
    used: dict[str, set[str]] = {}
    for m in manifests:
        for name, sha in m["binaries"].items():
            used.setdefault(name, set()).add(sha)
    sums = {}
    if (store / "SHA256SUMS").is_file():
        for line in (store / "SHA256SUMS").read_text().splitlines():
            sha, name = line.split()
            sums[Path(name).name] = sha
    ours = read_json(store / "BUILD.json").get(OWN_BINARY)
    own = None
    # a mixed report (our families re-measured beside reused references) names the one build
    # its nanocodec families were coded with (V25 per family); the reused runs' manifests
    # also hash the earlier build, which coded none of the points shown
    proven = (checked or {}).get(OWN_BINARY, {}).get("sha256")
    if ours and (proven == ours["sha256"] if proven else used.get(OWN_BINARY) == {ours["sha256"]}):
        own = {"commit": ours["commit"][:COMMIT_SHOWN], "date": commit_date(ours["commit"]),
               "version": ours["version"].removesuffix(ours["commit"]).strip(),
               "build": ours["build"], "sha256": ours["sha256"]}
    tools = read_json(store / "build-flags.json").get("tools", {})
    references = []
    for name, key, programs in REFERENCE_BUILDS:
        hashed = [p for p in programs if p in used]
        known = key in tools and hashed and all(used[p] == {sums.get(p)} for p in hashed)
        references.append({"name": name, "programs": list(programs)} | (
            {"version": tools[key]["ref"], "commit": tools[key]["commit"][:COMMIT_SHOWN],
             "lto": tools[key]["lto"], "pgo": tools[key]["pgo"]} if known else {"version": None}))
    return {"nanocodec": own, "references": references, "record": str(store)}


def recorded(manifests: list[dict], key: str) -> list[dict]:
    """The entries of a manifest list (patches, exceptions) over a report's runs, each once."""
    entries = [e for m in manifests for e in m.get(key) or []]
    return [e for i, e in enumerate(entries) if e not in entries[:i]]


def view(dataset: Dataset, mode: str, series: str, path: Path, store: Path) -> dict:
    """One report (a dataset in a rate mode, timed on one series) as a page view."""
    report = json.loads(path.read_text())
    body = report["series"][series]
    families = body["families"]
    twins = same_streams(families)
    thin = body["common_clips"] < THIN_COMMON_SHARE * body["view_clips"]
    # the builds the report's points were coded with, as its provenance checked them (V25)
    checked = report.get("provenance", {}).get("encoders", {})
    manifests = report["manifests"]
    return {
        "id": f"{dataset.key}-{mode}", "dataset": dataset.key, "rate_mode": mode,
        "view_clips": body["view_clips"], "common_clips": body["common_clips"],
        "primary_set": SET_OWN if thin else SET_COMMON,
        "zero_line": body["zero_line"], "front": body["front"],
        "machine_name": MACHINES[series][0], "machine": MACHINES[series][1],
        "timing_series": report["timing_series"] or series,
        "quality_series": report["quality_series"] or series,
        "phase_name": manifests[0]["phase_name"], "phase": manifests[0]["phase"],
        "procedure_commits": sorted({m["procedure_commit"] for m in manifests}),
        "patches": recorded(manifests, "patches"),
        "exceptions": recorded(manifests, "exceptions"),
        "binaries": manifests[0]["binaries"] | {
            name: encoder["sha256"] for name, encoder in checked.items()
            if name in manifests[0]["binaries"] and encoder.get("sha256")},
        "build": build_identity(manifests, store, checked),
        "envelope": report["envelope"], "speed_provisional": report["speed_provisional"],
        "refused_windows": report["refused_boxes"],
        "same_streams": twins, "source": str(path),
        "values": {f: family_values(row, report["envelope_dropped"].get(f, {}))
                   for f, row in families.items() if f not in twins},
    }


def site_data(bench: Path, series: str, store: Path = DEFAULT_BUILD_STORE) -> dict:
    """Every report found under `bench`, and the ones not there yet."""
    views, missing = [], []
    for dataset in DATASETS:
        for mode in MODES:
            path = report_path(bench, dataset.key, mode, series)
            if path.is_file():
                views.append(view(dataset, mode, series, path, store))
            else:
                missing.append({"id": f"{dataset.key}-{mode}", "dataset": dataset.key,
                                "rate_mode": mode, "path": str(path)})
    families = sorted({f for v in views for f in v["values"]})
    return {
        "procedure": UNRECORDED_PROCEDURE, "preview": PREVIEW,
        "procedure_note": UNRECORDED_NOTE.format(current=procedure_version()),
        "datasets": {d.key: {"name": d.name, "about": d.about} for d in DATASETS},
        "modes": MODES, "metrics": list(METRICS),
        "codecs": CODEC_NAMES, "codec_order": list(CODEC_ORDER),
        "points": {f: describe(f) for f in families},
        "views": views, "missing": missing,
    }


def write_site(data: dict, out: Path, history: dict | None = None) -> Path:
    """The preview directory: the pages, the shared site assets and the data."""
    results = out / "results"
    (results / "data").mkdir(parents=True, exist_ok=True)
    for page in sorted(PAGES.iterdir()):
        shutil.copyfile(page, results / page.name)
    for name in SHARED_ASSETS:
        shutil.copyfile(SITE / name, results / name)
    for name in ROOT_ASSETS:
        shutil.copyfile(SITE.parent / name, out / name)
    (results / "data" / DATA_NAME).write_text(json.dumps(data, indent=1, allow_nan=False) + "\n")
    if history is not None:
        (results / "data" / preview_history.DATA_NAME).write_text(
            json.dumps(history, indent=1, allow_nan=False) + "\n")
    return results / "index.html"


def main(argv: list[str] | None = None) -> None:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--out", type=Path, required=True, help="the preview directory (absolute)")
    ap.add_argument("--bench", type=Path, default=DEFAULT_BENCH,
                    help="where the bp3-<dataset>-<mode>-<series>-report directories are")
    ap.add_argument("--series", default="c8i", choices=sorted(MACHINES),
                    help="the timing series")
    ap.add_argument("--build-store", type=Path, default=DEFAULT_BUILD_STORE,
                    help="the build record of the runs' binaries (BUILD.json, build-flags.json)")
    ap.add_argument("--history", type=Path, default=preview_history.DEFAULT_HISTORY,
                    help="the history run's directory (days.json, reports/<day>/<mode>/)")
    ap.add_argument("--captions", type=Path, default=preview_history.DEFAULT_CAPTIONS,
                    help="the earlier history page's captions (their structural landings)")
    a = ap.parse_args(argv)
    if not a.out.is_absolute():
        ap.error("--out takes an absolute path")
    data = site_data(a.bench, a.series, a.build_store)
    shared = {"procedure": procedure_version(), "preview": PREVIEW,
              "machine_name": MACHINES[a.series][0], "machine": MACHINES[a.series][1],
              "codecs": CODEC_NAMES}
    history = preview_history.history_data(a.history, a.captions, shared, describe, finite)
    index = write_site(data, a.out, history)
    print(f"history: {history['status']}")
    for v in data["views"]:
        print(f"{v['id']}: {len(v['values'])} families, common set {v['common_clips']} of "
              f"{v['view_clips']} clips ({v['source']})")
        own = v["build"]["nanocodec"]
        print(f"  nanocodec build: {own['commit'] + ', ' + str(own['date']) if own else 'NOT RECORDED'}")
    for m in data["missing"]:
        print(f"{m['id']}: no report found ({m['path']})")
    print(f"wrote {index}")


if __name__ == "__main__":
    main()
