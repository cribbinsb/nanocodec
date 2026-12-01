"""The results site's data: JSON for web/results/, from docs/results.

It also copies the example sources the usage pages (web/docs/) show into
web/docs/examples/, so a page shows the compiled and tested code itself.

    python3 -m nceval.site            # write web/results/data/*.json
    python3 -m nceval.site --check    # exit 1 (listing the files) if any is out of date
    python3 -m nceval.site --changed-since REF   # write only if an input changed since REF
    python3 -m nceval.site --unpublished-paths   # held-back datasets' files (publish_public.py)

Every figure the results pages (web/results/*.html) show comes from here, and everything here comes from the checked-in
result files that the measuring tools write (nceval.chart, nceval.rc_cost,
nceval.svc_chart, tools/dev/independent_report.py, tools/web/bench.py): no
figure is typed by hand. The pages render the JSON in the browser. tools/dev/land.sh regenerates them
(--changed-since) whenever a landing changes an input (INPUTS), so they are
never stale on the integration branch; eval/tests/test_site.py checks that no
page carries a figure of its own.

The JSON keeps the source files' precision; the pages choose the display
rounding. Command lines are the harness's own (cbr.Family.command for the CBR
points, the timing plan's argv for the fixed-QP timing runs), with tool paths
reduced to program names and example file names.
"""

from __future__ import annotations

import argparse
import csv
import functools
import json
import math
import re
import subprocess
import statistics
import sys
from collections import Counter
from dataclasses import dataclass
from pathlib import Path

from . import buffer_note, fairness
from .cbr import (ANCHOR_PRESET_PREFIXES, ANCHOR_TOOLS, BUFFER_MS, RT_CYCLIC_AQ, Family,
                  preset_anchor)
from .chart import LENS_REFERENCES, LOW_LADDER_KBPS, OURS, RATE_REGIMES, UPPER_LADDER_KBPS
from .clips import Clip
from .codecs import Codec
from .config import load_paths
from .encoders.nanocodec import current_family_name, preset_cli_args
from .plotted import own_names
from .publicnames import credit
from .realuse import DEFAULT_FRAMES

REPO = Path(__file__).resolve().parents[2]
RESULTS = REPO / "docs" / "results"
INDEPENDENT = RESULTS / "independent-2026-11-13"
SITE_DATA = REPO / "web" / "results" / "data"
#: The rate ladder (720p30 kbps, scaled by pixel rate^0.75) the published pre-BP-3 charts were
#: measured on. The dev screens moved to BP-3.10's ladder (nceval.rate_ladder) on 2026-11-24;
#: these pages describe the charts as measured.
CHART_LADDER_KBPS = (150, 300, 600, 1200)
#: The conditions the published pre-BP-3 charts coded ours under: the shipped defaults.
CHART_CONDITIONS = fairness.SHIPPED_DEFAULTS
#: The published CBR charts' libvpx and libaom points were coded before their real-time
#: families gained cyclic-refresh AQ (cbr.RT_CYCLIC_AQ, 2026-11-23), with AQ off: the pages
#: show their commands as they ran. Drop this when the charts are re-measured.
CHART_REFS_WITHOUT_CYCLIC_AQ = True
DOCS_EXAMPLES = REPO / "web" / "docs" / "examples"
#: The sources the usage pages show: crates/nc-capi/examples/roundtrip.c is built
#: and run by tools/ci/capi_check.sh, the Rust example by the workspace tests.
DOCS_SOURCES = {
    "roundtrip.c": "crates/nc-capi/examples/roundtrip.c",
    "nanocodec.h": "crates/nc-capi/include/nanocodec.h",
    "encode_decode.rs": "crates/nc-h264/examples/encode_decode.rs",
}

#: Example source for the command lines shown in tooltips: the ladder's
#: reference size and rate (720p30, the 600 kbps rung), one key in 150 frames.
EXAMPLE_CLIP = Clip(name="example", yuv=Path("input.yuv"), width=1280, height=720, fps=30.0,
                    frames=DEFAULT_FRAMES, source_kbps=0.0, content_class="", split="")
EXAMPLE_KBPS = 600
EXAMPLE_INTRA_PERIOD = 2 * DEFAULT_FRAMES  # past the window: one key frame
EXAMPLE_OUTPUT = Path("out.bin")
OPENH264_TOOL = "openh264-harness"
OWN_TOOL = "nanocodec"

#: The chart views, one per (clip set, zero line): the Jetson CSV (the x86 CSV
#: is the same stem with `-x86`) and the build record, as nceval.chart writes them.
#: The zero line is x264 medium at its default (psychovisual) tuning or at
#: `--tune zerolatency,psnr`.
TUNED_ZERO = "x264-medium~psnr"
DEFAULT_ZERO = "x264-medium"


@dataclass(frozen=True)
class ChartView:
    """One CBR chart on the site. This list is also what a release re-measures
    (tools/dev/chart_refresh.py `clipset_views`): a view added here is refreshed
    with the rest, so no published chart is left on an older build."""
    id: str
    clipset: str
    zero: str
    stem: str
    builds: str
    #: The clip set file the chart measured (in the clips directory); None: the
    #: development clips (chart_refresh's main chart).
    clips: str | None = None
    #: The chart's title after "Bitrate vs encode speed, " (chart_refresh's render).
    heading: str = ""
    #: The metric-tuned references coded on this clip set (nceval.chart render --tuned);
    #: None: every one (cbr TUNED).
    tuned: str | None = None


#: One zero line on the site (owner, 2026-11-15): x264 medium --tune psnr.
CHART_VIEWS = (
    ChartView("fresh-psnr", "fresh", TUNED_ZERO,
              "bd-vs-speed-independent_fresh_2026-11-13-vs-x264-medium-psnr",
              "bd-vs-speed-independent_fresh_2026-11-13-builds.json",
              "independent_fresh_2026-11-13.json", "held-out clips"),
    ChartView("heldout-psnr", "heldout", TUNED_ZERO,
              "bd-vs-speed-independent_2026-11-13-vs-x264-medium-psnr",
              "bd-vs-speed-independent_2026-11-13-builds.json",
              "independent_2026-11-13.json", "held-out clips"),
    ChartView("dev-psnr", "dev", TUNED_ZERO, "bd-vs-speed-vs-x264-medium-psnr",
              "bd-vs-speed-builds.json"),
    # VC-1K's metric-tuned twins were never coded (only the tuned zero line): its
    # render shows none but that one
    ChartView("vc1k-psnr", "vc1k", TUNED_ZERO, "bd-vs-speed-vc1k_2026-11-18-vs-x264-medium-psnr",
              "bd-vs-speed-vc1k_2026-11-18-builds.json", "vc1k_2026-11-18.json",
              "VC-1K phone video calls", tuned=TUNED_ZERO),
)
CLIPSETS = {
    "fresh": "Held-out, fresh: videos none of our tuning used",
    "heldout": "Held-out, all: the fresh clips plus an earlier held-out check",
    "dev": "Development: the clips we tune beside",
    "vc1k": "VC-1K (phone video calls): phone recordings from Meta's VC-1K dataset, none of "
            "our tuning used, stratified by motion, lighting and environment",
}


@dataclass(frozen=True)
class Dataset:
    """A clip set from an outside dataset: its credit and licence (shown wherever its
    numbers are), the selection file whose strata and mix the captions quote, and the
    pages' wording for it (the pages carry no dataset text of their own).

    `published` False holds the dataset back: no site output (chart and Fixed QP views,
    clip tables, captions) carries it, and the public mirror
    (~/nanocodec-data/work/overnight/publish_public.py, through `--unpublished-paths`)
    leaves out its result files (`files`, git pathspec globs). The measurements stay in
    this repository; setting it True publishes them with the next site and mirror run."""
    name: str
    short: str
    credit: str
    url: str
    licence: str
    note: str
    about: str
    sample_rule: str
    selection: str
    published: bool
    files: tuple[str, ...]


#: Outside datasets by site clip-set id. VC-1K is non-commercial and shows participants'
#: faces: the site carries its numbers and clip names only, never a frame or stream.
#: Published with release 0.4.0 (owner, 2026-11-18).
DATASETS = {
    "vc1k": Dataset(name="VC-1K (phone video calls)", short="VC-1K",
                    credit="VC-1K (Meta, CC BY-NC 4.0)",
                    url="https://github.com/facebookresearch/VC-1K",
                    licence="CC BY-NC 4.0",
                    note="numbers only: no frames, thumbnails or streams of these clips are "
                         "published (most show participants' faces)",
                    about="(Meta, CC BY-NC 4.0), drawn by a fixed stratified rule and used by "
                          "none of our tuning; we publish its numbers and clip names only, "
                          "never its frames or streams.",
                    sample_rule="the VC-1K set (one clip per motion × lighting cell, the "
                                "environment alternating, each the first of its stratum in the "
                                "selection’s fixed order)",
                    selection="eval/clipset/vc1k.json",
                    published=True,
                    files=("docs/results/*vc1k*", "eval/clipset/vc1k.json",
                           "eval/clipset/vc1k_excluded.json")),
}


def shown(clipset: str) -> bool:
    """Whether the site carries a clip set: ours always, an outside dataset's once published."""
    return clipset not in DATASETS or DATASETS[clipset].published


#: Outside datasets' development clips (screening pool only): never published, whatever
#: their dataset's `published` says. VC-1K's dev set (eval/clipset/select_vc1k.py --dev).
DEV_ONLY_FILES = ("eval/clipset/vc1k_dev*.json",)


def unpublished_paths() -> list[str]:
    """The files (git pathspec globs) the public mirror leaves out: the held-back
    datasets' results and every development clip selection."""
    return [*(path for d in DATASETS.values() if not d.published for path in d.files),
            *DEV_ONLY_FILES]
TIMING_PLAN = "bd-vs-speed-plan.json"
#: The speed machines, in the site's order: the Jetson's Arm core, the x86 timing machine
#: (AWS c8a.large, Zen 5), the x86 one without AVX-512 (AWS c6a.large, Zen 3) and the server
#: Arm one (AWS c8g.large, Graviton4).
PLATFORMS = ("jetson", "x86", "zen3", "graviton")
#: The machines whose CBR fps reach the site through nceval.chart's CSVs; the others' (each
#: timed in one go, tools/dev/aws_timing.py) come straight from their record (cbr_fps).
CHART_CSV_PLATFORMS = ("jetson", "x86")
#: The CBR charts' timing per machine (tools/dev/anchor_chart_timing.py records).
TIMING_FILES = {"jetson": "bd-vs-speed-timing.json", "x86": "bd-vs-speed-timing-x86.json",
                "zen3": "bd-vs-speed-timing-zen3.json",
                "graviton": "bd-vs-speed-timing-graviton.json"}
HARDWARE_CSV = "bd-vs-speed-hardware.csv"
RC_COST_GLOB = "rc-cost-*.csv"
SVC_CSV = "svc-chart.csv"
WASM_CSV = "wasm-speed.csv"
#: The 20 s window study (tools/dev/independent_report.py), one build, the same 71 sources.
WINDOW_FILES = {"short": "long150-c9cff89f", "long": "long600-c9cff89f"}
WINDOW_GROUP = "all"
WASM_MODULE = "relaxed"  # the module the demo loads where the browser supports it
#: WASM encode rows the bench measured with the wrong first-key seed (wasm-speed.md, Caution).
CODEC_ORDER = ("h264", "hevc", "vvc", "av1", "vp9", "av2")
CODEC_NAMES = {"h264": "H.264", "hevc": "HEVC", "vvc": "VVC", "av1": "AV1", "vp9": "VP9",
               "av2": "AV2"}
#: Reference projects: the program behind each anchor kind, its codec, and the
#: version key in a build record's `tools`.
PROJECTS = {
    "x264": ("x264", "h264", "x264"),
    "x265": ("x265", "hevc", "x265"),
    "svt": ("SVT-AV1", "av1", "svt"),
    "aom": ("libaom", "av1", "libaom"),
    "vpx": ("libvpx", "vp9", "libvpx"),
    "openh264": ("openh264", "h264", ""),
    "nvenc": ("NVIDIA NVENC", "", ""),
    "vvenc": ("VVenC", "vvc", ""),
}
OPENH264_FAMILY = "openh264-baseline"
#: Versions of the references outside a chart build record's `tools`: openh264 as
#: pinned (tools/anchors/versions.env, OPENH264_REF), HM and VVenC as the fixed-QP
#: lens ran them (`TAppEncoder` and `vvencFFapp` print these).
VERSIONS_FILE = REPO / "tools/anchors/versions.env"
LENS_TOOL_VERSIONS = {"HM": "19.0", "VVenC": "1.14.0"}
#: The fixed-QP lens (written by its run into the site's data, nceval.ctc): the
#: overview's Fixed QP chart plots one of its columns, against its zero line at fixed QP
#: (x264 medium --tune zerolatency,psnr once re-based, nceval.ctc.lensrows).
LENS_DATA = "fixed-qp-lens.json"
LENS_COLUMN = "profile"
#: The lens columns as the Fixed QP page names them (web/results/fixed-qp.js COLUMNS).
LENS_COLUMN_NAMES = {"constant": "Constant QP", "strict": "Strict", "profile": "Profile",
                     "cbr_settings": "CBR settings"}
#: The Fixed QP views' metrics, the first the default (results audit 2026-11-23,
#: finding 5): BD-PSNR-YUV, 6:1:1 as nceval.metrics computes it (the JVET weighting),
#: then J beside it and luma PSNR alone; the lens adds the AOM CTC's Weighted
#: (0.92 Y + 0.04 Cb + 0.04 Cr of the per-plane BD-rates).
QP_METRICS = ("psnr", "j", "psnr_y", "vmaf", "ms_ssim")
LENS_METRICS = (*QP_METRICS[:3], "weighted", *QP_METRICS[3:])
#: The Fixed QP chart's speed: every lens encoder timed on the lens's own encodes
#: (tools/dev/fixedqp_timing.py), per machine; a machine without a record has no speed.
LENS_TIMING_FILES = {"jetson": "fixed-qp-timing-jetson.json", "x86": "fixed-qp-timing-x86.json",
                     "zen3": "fixed-qp-timing-zen3.json",
                     "graviton": "fixed-qp-timing-graviton.json"}


@dataclass(frozen=True)
class SampleQpView:
    """A Fixed QP view on a sample of a CBR chart's clip set (nceval.fixedqp gap
    --clipset, x264 medium as the zero): its quality and its own timing on the same
    encodes (tools/dev/fixedqp_timing.py plan-pool), per machine."""
    id: str
    clipset: str
    data: str
    timing: dict[str, str]
    condition: str


#: The Fixed QP views on our clip sets, beside the standards lens.
SAMPLE_QP_VIEWS = (
    SampleQpView("qp-fresh", "fresh", "fixed-qp-fresh-2026-11-16.json",
                 {"jetson": "fixed-qp-fresh-timing-jetson.json",
                  "x86": "fixed-qp-fresh-timing-x86.json"}, "held-out, fresh"),
    SampleQpView("qp-vc1k", "vc1k", "fixed-qp-vc1k-2026-11-18.json",
                 {"x86": "fixed-qp-vc1k-timing-x86.json"}, "VC-1K"),
)
#: Lens test names that are chart families under another name (the chart's timing
#: is theirs); the rest are timed only by the lens run.
LENS_FAMILIES = {"x264-medium+psnr": TUNED_ZERO,
                 "aom-rt-s10": "libaom-av1-cpu10", "aom-rt-s8": "libaom-av1-cpu8",
                 "vpx-vp9-rt-s7": "libvpx-vp9-cpu7", "vpx-vp9-rt-s9": "libvpx-vp9-cpu9",
                 "vpx-vp9-good-s2": "libvpx-vp9-cpu2~good", "vvenc-faster-ld": "vvenc-ld-faster"}
#: Lens-only reference encoders the harness has no family for.
LENS_ONLY = {"hm-ldp": {"owner": "HM", "codec": "hevc", "preset": "LDP", "tune": "",
                        "ours": False, "version_key": "", "label": "HM (reference model), low delay P"}}
OWN_PREFIX = "nanocodec-"
#: The published release whose profile-guided builds the charts are timed on
#: (tools/release/release.py writes it at a release's chart stage): {"version",
#: "commit" (8 characters), "build": "PGO"}. Speed captions name it.
RELEASE_FILE = RESULTS / "release.json"
#: Shipped presets a view has not measured yet, said explicitly: {view id: {family:
#: reason}}. `--check` fails on a shipped preset (nceval.plotted) that a view has
#: neither measured nor listed here, and on an entry the view has since measured.
NOT_MEASURED_FILE = RESULTS / "not-measured.json"
TUNE_SEPARATOR = "~"
#: Each codec's Default is the ladder's medium (no preset file): its preset
#: name, and what its unsuffixed chart label ("H.264") gains on the site.
DEFAULT_PRESET = "Medium"
DEFAULT_LABEL = "Medium (default)"


#: Chart labels dated results recorded before the preset rename (2026-11-15).
OLD_LABEL_WORDS = {" Fastest": " Veryfast"}


def read_csv(path: Path) -> list[dict[str, str]]:
    """A results CSV, dated ones' pre-rename family names and labels in today's form."""
    with path.open(newline="") as f:
        rows = list(csv.DictReader(f))
    for row in rows:
        if "family" in row:
            row["family"] = current_family_name(row["family"])
        if "label" in row:
            for old, new in OLD_LABEL_WORDS.items():
                row["label"] = row["label"].replace(old, new)
    return rows


def number(text: str | None) -> float | None:
    """A CSV cell as a number; empty or missing cells are None."""
    if text is None or text.strip() == "":
        return None
    return float(text.replace("+", ""))


# --- families: who, which codec, which preset, the command line ---------------------------

def anchor_kind(base: str) -> str:
    if base == OPENH264_FAMILY:
        return "openh264"
    if base.startswith("nvenc-"):
        return "nvenc"
    for kind, prefix in ANCHOR_PRESET_PREFIXES.items():
        if base.startswith(prefix) and len(base) > len(prefix):
            return kind
    raise ValueError(f"unknown family {base!r}")


def describe(family: str, label: str) -> dict:
    """Owner, codec, preset and tuning of a chart family."""
    base, _, tune = family.partition(TUNE_SEPARATOR)
    if base.startswith(OWN_PREFIX):
        codec, _, preset = base.removeprefix(OWN_PREFIX).partition("@")
        name = preset.capitalize() if preset else DEFAULT_PRESET
        return {"owner": "nanocodec", "codec": codec, "preset": name, "tune": "", "ours": True,
                "version_key": "",
                "label": f"nanocodec {label}" if preset else f"nanocodec {label} {DEFAULT_LABEL}"}
    kind = anchor_kind(base)
    project, codec, version_key = PROJECTS[kind]
    preset = base.removeprefix(ANCHOR_PRESET_PREFIXES.get(kind, base))
    return {"owner": project, "codec": codec, "preset": preset, "tune": tune, "ours": False,
            "version_key": version_key, "label": label}


def program_tool(kind: str, _paths) -> Path:
    """An anchor's program by name only: the site shows commands, it runs nothing."""
    return Path(ANCHOR_TOOLS[kind])


def chart_family(family: str) -> Family:
    """The harness's Family for a chart point, with tool paths as program names."""
    base, _, _ = family.partition(TUNE_SEPARATOR)
    if base.startswith(OWN_PREFIX):
        codec, _, preset = base.removeprefix(OWN_PREFIX).partition("@")
        return Family(base, Codec(codec), Path(OWN_TOOL), preset_cli_args(codec, preset),
                      own=True, conditions=CHART_CONDITIONS)
    if base == OPENH264_FAMILY:
        return Family(family, Codec.H264, Path(OPENH264_TOOL), kind="openh264",
                      profile=family.partition(TUNE_SEPARATOR)[2])
    return preset_anchor(family, load_paths(), tool=program_tool)


def cbr_command(family: str) -> str | None:
    """The CBR command line of a chart point at the example clip and rate."""
    if family.startswith("nvenc-"):
        return None  # ffmpeg with a GPU encoder: described in the method, not a CPU command
    argv = chart_family(family).command(EXAMPLE_CLIP, DEFAULT_FRAMES, EXAMPLE_INTRA_PERIOD,
                                        EXAMPLE_OUTPUT, None, kbps=EXAMPLE_KBPS)
    if CHART_REFS_WITHOUT_CYCLIC_AQ:
        argv = [a for a in argv if a != RT_CYCLIC_AQ]
    return " ".join(argv)


def timing_commands(plan: dict) -> dict[str, dict]:
    """The timing command of each family on the plan's first clip (its own CBR quality
    encode at that clip's timed rung, nceval.chart_timing)."""
    out = {}
    for family, point in plan["points"].items():
        example = point["example"]  # the plan's record (nceval.chart_timing.plan_record)
        clip = example["clip"]
        argv = [Path(a.replace("{BIN}/", "")).name if a.startswith("{BIN}") else a
                for a in example["argv"]]
        argv = [{"{INPUT}": "input.yuv", "{OUTPUT}": str(EXAMPLE_OUTPUT)}.get(a, a) for a in argv]
        out[family] = {"clip": clip, "kbps": example["kbps"], "command": " ".join(argv)}
    return out


# --- the chart explorer ---------------------------------------------------------------------

#: A CBR chart's selectable metrics, in order: J, J in each rate regime (nceval.chart
#: RATE_REGIMES), PSNR-YUV and its luma alone, VMAF v1, MS-SSIM; a metric no point of a
#: view has (a chart measured before it was recorded) is left out (present_metrics).
CBR_METRICS = ("j", *(f"j_{r.key}" for r in RATE_REGIMES), "psnr", "psnr_y", "vmaf",
               "ms_ssim")


def present_metrics(metrics: tuple[str, ...], values: dict[str, dict]) -> list[str]:
    return [m for m in metrics if any(v.get(m) is not None for v in values.values())]


def chart_rate_checks(row: dict[str, str]) -> dict:
    """A chart CSV row's rate checks (nceval.chart.RateCounts: one rule for every encoder).
    A chart rendered before 2026-11-23 has only its old rate-invalid count, a different
    rule (our key loan deducted), shown under that name until the chart is re-rendered."""
    if "over_buffer_points" in row:
        return {"over_buffer_points": int(row["over_buffer_points"]),
                "over_target_points": int(row["over_target_points"]),
                "rate_points": int(row["rate_points"])}
    return {"rate_invalid_points": int(row["rate_invalid_points"] or 0)}


def chart_row(row: dict[str, str], fps: dict[str, float | None]) -> dict:
    return {
        "j": number(row["bd_j_pct"]), "psnr": number(row["bd_psnr_yuv_pct"]),
        "vmaf": number(row["bd_vmaf_v1_pct"]), "ms_ssim": number(row.get("bd_ms_ssim_pct")),
        "psnr_y": number(row.get("bd_psnr_y_pct")),
        **{f"j_{r.key}": number(row.get(f"bd_j_{r.key}_pct")) for r in RATE_REGIMES},
        **{f"clips_{r.key}": int(row[f"clips_{r.key}"]) if row.get(f"clips_{r.key}") else None
           for r in RATE_REGIMES},
        # charts measured before XPSNR was recorded have no column: not measured
        "xpsnr": number(row.get("bd_xpsnr_yuv_pct")),
        # the clips the XPSNR figure averages (chart.reported_pair): may be fewer than J's
        "xpsnr_clips": int(row["xpsnr_clips"]) if row.get("xpsnr_clips") else None,
        "iqr": [number(row["iqr_low_pct"]), number(row["iqr_high_pct"])],
        "clips_scored": int(row["clips_scored"]), "clips": int(row["clips"]),
        "fps": fps,
        "flagged": row["flagged"] == "1", "chained": int(row["clips_chained"] or 0),
        **chart_rate_checks(row),
    }


def cbr_fps(platform: str, family: str) -> float | None:
    """A CBR chart family's fps on a machine whose timing record the site reads directly:
    1000 over the geometric mean of its per-clip ms per frame (nceval.chart.with_speed's
    fps); a metric-tuned twin without its own timing takes its default-tuned twin's, as
    the chart does (with_twin_speed)."""
    points = cbr_timing().get(platform, {}).get("points", {})
    entry = points.get(family) or points.get(family.partition(TUNE_SEPARATOR)[0])
    if not entry:
        return None
    ms = list(entry["ms_per_frame"].values())
    return round(1000 / math.exp(sum(map(math.log, ms)) / len(ms)), 2)


@functools.cache
def cbr_timing() -> dict[str, dict]:
    """The CBR charts' timing records that exist, by machine."""
    return timing_records(TIMING_FILES)


def chart_view(view: ChartView) -> tuple[dict, dict[str, str]]:
    jetson = read_csv(RESULTS / f"{view.stem}.csv")
    x86 = {r["family"]: number(r["fps_x86"]) for r in read_csv(RESULTS / f"{view.stem}-x86.csv")}
    builds = json.loads((RESULTS / view.builds).read_text())
    values = {r["family"]: chart_row(r, {"jetson": number(r["fps_jetson"]),
                                         "x86": x86.get(r["family"]),
                                         **{p: cbr_fps(p, r["family"]) for p in PLATFORMS
                                            if p not in CHART_CSV_PLATFORMS}})
              for r in jetson}
    labels = {r["family"]: r["label"] for r in jetson}
    clips = max(v["clips"] for v in values.values())
    return ({"id": view.id, "clipset": view.clipset, "zero": view.zero, "rate_mode": "cbr",
             "clips": clips, "source": [f"docs/results/{view.stem}.csv",
                                        f"docs/results/{view.stem}-x86.csv",
                                        *(f"docs/results/{TIMING_FILES[p]}" for p in cbr_timing()
                                          if p not in CHART_CSV_PLATFORMS)],
             "builds": builds["builds"], "base_build": builds["base"],
             "family_builds": {current_family_name(f): b for f, b in builds["families"].items()},
             # families whose streams a later build was checked to code byte-identically
             # (chart_refresh verify), so their points stand for that build too
             "family_timed_on": {current_family_name(f): b
                                 for f, b in builds.get("timed_on", {}).items()},
             "tools": builds["tools"],
             "metrics": with_xpsnr(present_metrics(CBR_METRICS, values), values),
             "values": values}, labels)


def with_xpsnr(metrics: list[str], values: dict[str, dict]) -> list[str]:
    """A view's selectable metrics: XPSNR joins them once any point of the view has
    it (the page shows the others' as not measured)."""
    measured = any(v.get("xpsnr") is not None for v in values.values())
    return [*metrics, "xpsnr"] if measured else metrics


def timing_records(files: dict[str, str]) -> dict[str, dict]:
    """Each machine's fixed-QP timing record (tools/dev/fixedqp_timing.py) that exists."""
    return {platform: json.loads((RESULTS / file).read_text())
            for platform, file in files.items() if (RESULTS / file).is_file()}


def lens_timing() -> dict[str, dict]:
    return timing_records(LENS_TIMING_FILES)


def speed_notes(timing: dict[str, dict]) -> dict[str, dict]:
    """What each machine's timing record covers, for the chart's caption."""
    return {platform: {"platform": record["platform"], "sequences": len(record["sequences"]),
                       "frames": record["frames"],
                       "quantizers": max(record["quantizers_timed"].values()),
                       "build": timed_builds(record)}
            for platform, record in timing.items()}


@functools.cache
def crate_version(commit: str) -> str | None:
    """The workspace version in Cargo.toml at a commit; None for a commit git does not know."""
    shown_toml = subprocess.run(["git", "show", f"{commit}:Cargo.toml"], cwd=REPO,
                                capture_output=True, text=True)
    match = re.search(r'^version = "([^"]+)"', shown_toml.stdout, re.MULTILINE)
    return match.group(1) if shown_toml.returncode == 0 and match else None


def is_release_commit(commit: str) -> bool:
    """Whether a commit is a release's own: the one commit that sets the workspace to a new
    version (tools/release/release.py, stage commit)."""
    version = crate_version(commit)
    return version is not None and crate_version(f"{commit}^") != version


def build_label(build: str, kind: str | None = None) -> str:
    """A build of ours as captions name it, with its released crate version: the release's
    (RELEASE_FILE) as 'release 0.3.0, PGO build (1a2b3c4d)', another release commit as
    'release 0.2.0 (1a2b3c4d)', any other commit as 'development build 1a2b3c4d (crate version
    0.1.0)' (not a release: the version it carries is the last one released before it), and a
    commit git does not know by its name alone. `kind` ('PGO', 'plain') is how the measured
    binary was built, where the record says."""
    built = f", {kind} build" if kind else ""
    if RELEASE_FILE.is_file():
        release = json.loads(RELEASE_FILE.read_text())
        if build == release["commit"]:
            return f"release {release['version']}, {kind or release['build']} build ({build})"
    version = crate_version(build)
    if version is None:
        return build
    if is_release_commit(build):
        return f"release {version}{built} ({build})"
    return f"development build {build}{f', {kind}' if kind else ''} (crate version {version})"


def timed_builds(record: dict) -> str | None:
    """The builds a timing record's encoders of ours ran on: the most common (the record's
    own where no point names one), and any other build some points carry (fixedqp_timing.py merge,
    anchor_chart_timing.py merge --build-for, chart_refresh), e.g. 'b11b2f83; 2860f897 for 7';
    None for a record that names no build."""
    counts = Counter(point.get("build", record.get("build"))
                     for name, point in record["points"].items() if name.startswith(OWN_PREFIX))
    counts.pop(None, None)
    main = counts.most_common(1)[0][0] if counts else None
    if main is None:
        return None
    later = sorted((b, n) for b, n in counts.items() if b != main)
    if not later:
        return build_label(main)
    return "; ".join([build_label(main), *(f"{build_label(b)} for {n}" for b, n in later)])


# --- what each table was measured on --------------------------------------------------------

#: Where, when and on which build of ours each result outside the charts was measured, by
#: source (a path under docs/results): the record each measuring run leaves beside its data.
#: Per source: date; commits {commit: what it covers, "" for everything}; build, how our binary
#: was built ("PGO" or "plain"); machines; references (the other implementations and their
#: versions); and, for a table with no build of ours in it, reference_only (why).
PROVENANCE_FILE = RESULTS / "provenance.json"
#: Generated data files that hold no measurement (provenance_problems skips them), and why.
NOT_MEASURED_DATA = {"clips.json": "the clip sets' lists and exclusions"}
#: The machines' names in the charts' captions.
PLATFORM_NAMES = {"jetson": "Jetson", "x86": "x86 (Zen 5)", "zen3": "x86 without AVX-512 (Zen 3)",
                  "graviton": "server Arm (Graviton4)"}


def measured(source: str) -> dict:
    """A result source's 'measured on' record for its page: when, on which builds of ours (with
    their crate versions), on which machines and against which references, as the caption the
    page shows."""
    entry = json.loads(PROVENANCE_FILE.read_text())["sources"][source]
    builds = [build_label(commit, entry.get("build")) + (f" for {what}" if what else "")
              for commit, what in entry.get("commits", {}).items()]
    ours = (f"on nanocodec {'; '.join(builds)}" if builds
            else f"with no build of ours ({entry['reference_only']})")
    caption = f"Measured {entry['date']} {ours}. " + " ".join(f"{m}." for m in entry["machines"])
    if entry.get("references"):
        caption += f" References: {entry['references']}."
    return {"date": entry["date"], "builds": builds,
            "reference_only": entry.get("reference_only"), "caption": caption}


def view_measured(view: dict, timing_builds: dict[str, str]) -> dict:
    """A chart view's 'measured on' record: each build its points of ours were measured at
    (labels: its caption name, with the crate version; quality: how many presets each), the
    builds our encoders were timed at on each machine (`timing_builds`: the CBR charts' records;
    a Fixed QP view carries its own), and the day the release's points were measured."""
    if "family_builds" in view:
        # a family whose streams the newer build was checked to code byte-identically
        # (chart_refresh's stream check) stands for that build: its points are that build's
        # (chart_refresh records `timed_on` only after that check passed)
        current = {f: view["family_timed_on"].get(f, b) for f, b in view["family_builds"].items()}
        counts = Counter(current.values())
        quality = []
        for b, n in counts.most_common():
            same = sorted({view["family_builds"][f] for f, c in current.items()
                           if c == b and view["family_builds"][f] != b})
            quality.append(f"{build_label(b)} for {n} preset{'s' if n > 1 else ''}" + (
                f" ({sum(1 for f, c in current.items() if c == b and view['family_builds'][f] != b)}"
                f" of them coded by it byte-identically to the build that first coded and scored"
                f" them, {', '.join(same)}: streams checked by hash)" if same else ""))
        family_labels = {f: build_label(b) for f, b in current.items()}
    else:
        counts = Counter([view["build_commit"].split()[0]])
        quality = [f"{build_label(next(iter(counts)))} for every preset"]
        # the Fixed QP page's lens columns coded on another build (nceval.ctc.lensrows)
        quality += [f"the {LENS_COLUMN_NAMES.get(c, c)} column of the Fixed QP page at "
                    f"{build_label(b)}" for c, b in view.get("column_builds", {}).items()]
        family_labels = {}
    speed = timing_builds if "speed" not in view else {
        platform: note["build"] for platform, note in view["speed"].items() if note["build"]}
    timed = "; ".join(f"{label} on {', '.join(PLATFORM_NAMES[p] for p, b in speed.items() if b == label)}"
                      for label in Counter(speed.values()))
    dated = ""
    if RELEASE_FILE.is_file():
        release = json.loads(RELEASE_FILE.read_text())
        if release.get("date") and release["commit"] in counts:
            dated = f"Release {release['version']}'s points were measured {release['date']}."
    record = {"labels": {b: build_label(b) for b in counts}, "family_labels": family_labels,
              "builds": quality,
              "quality": f"Quality: ours measured at {'; '.join(quality)}.",
              "speed": f"Speed: ours timed at {timed}." if timed else "", "dated": dated}
    record["caption"] = " ".join(filter(None, (record["quality"], record["speed"], dated)))
    return record


def provenance_problems(files: dict[Path, str]) -> list[str]:
    """Each generated data file, and each chart view, that does not say what it was measured on."""
    problems = []
    for path, text in files.items():
        if path.parent != SITE_DATA or path.suffix != ".json" or path.name in NOT_MEASURED_DATA:
            continue
        data = json.loads(text)
        records = ([(f"{path.name} view {v['id']}", v.get("measured")) for v in data["views"]]
                   if path.name == "chart.json" else [(path.name, data.get("measured"))])
        problems += [f"{name}: names no build it was measured on (record it in "
                     f"{PROVENANCE_FILE.relative_to(REPO)})" for name, record in records
                     if not record or not record.get("caption")
                     or not (record.get("builds") or record.get("reference_only"))]
    return problems


def size_range(sizes: list[tuple[int, int]]) -> str:
    """'1280×720 to 480×270': the largest and smallest frame by pixel count; frames of one
    pixel count (portrait and landscape 720p) as '720×1280 or 1280×720'."""
    big, small = max(sizes, key=lambda s: s[0] * s[1]), min(sizes, key=lambda s: s[0] * s[1])
    if big[0] * big[1] == small[0] * small[1]:
        return " or ".join(f"{w}×{h}" for w, h in sorted(set(sizes)))
    return f"{big[0]}×{big[1]} to {small[0]}×{small[1]}"


def fixed_qp_view() -> dict | None:
    """The overview's Fixed QP chart: the lens (LENS_DATA, column LENS_COLUMN) against
    x264 medium at fixed QP, at each encoder's single-thread speed on the lens's own
    encodes (LENS_TIMING_FILES: the same sequences and quantizers); an encoder not
    timed on a machine has no speed there (the site lists it under the chart)."""
    from .ctc.conditions import AOM_LD, POINTS
    path = SITE_DATA / LENS_DATA
    if not path.is_file():
        return None
    lens = json.loads(path.read_text())
    timing = lens_timing()
    values = {}
    for row in lens["rows"]:
        if row["column"] != LENS_COLUMN and row["test"].startswith(OWN_PREFIX):
            continue
        family = LENS_FAMILIES.get(row["test"], row["test"])
        if family in values:
            continue  # a reference encoder's rows are the same in every column
        values[family] = {
            "weighted": row["weighted"], "j": row["j"], "psnr": row["psnr_yuv"],
            "psnr_y": row.get("psnr_y"), "vmaf": row["vmaf"], "ms_ssim": row["ms_ssim"],
            "xpsnr": row.get("xpsnr"),
            "xpsnr_clips": row.get("xpsnr_clips"), "iqr": None,
            "clips_scored": row["n"], "clips": None, "flagged": False, "chained": 0,
            "rate_invalid_points": 0,
            # never the lens run's own fps: not a timing (other runs, shared load)
            "fps": {platform: (timing[platform]["points"].get(row["test"]) or {}).get("fps")
                    if platform in timing else None for platform in PLATFORMS}}
    anchor = lens["rows"][0]["anchor"]
    return {"id": "qp", "clipset": "ctc", "zero": LENS_FAMILIES.get(anchor, anchor),
            "rate_mode": "qp",
            "clips": max(v["clips_scored"] for v in values.values()),
            "build_commit": lens["build_commit"], "condition": lens["condition"],
            "column": LENS_COLUMN, "column_builds": lens.get("column_builds", {}),
            "source": [*lens["source"], *(f"docs/results/{LENS_TIMING_FILES[p]}" for p in timing)],
            "speed": speed_notes(timing), "frames": AOM_LD.frames,
            "points": len(next(iter(POINTS.values()))),
            "size_range": size_range([(q.width, q.height) for q in AOM_LD.sequences]),
            "lens_names": {row["test"]: LENS_FAMILIES.get(row["test"], row["test"])
                           for row in lens["rows"]},
            "metrics": with_xpsnr(list(LENS_METRICS), values),
            "values": values}


def sample_qp_view(qp: SampleQpView) -> dict | None:
    """A Fixed QP chart on a clip-set sample: every encoder at fixed QP against the run's
    anchor (qp.data), at its speed on the same encodes (qp.timing). A point scored on
    fewer clips than the view's is flagged: nceval.fixedqp site scores every point on
    one clip set, so only a record made before that rule has such points."""
    path = RESULTS / qp.data
    if not path.is_file():
        return None
    run = json.loads(path.read_text())
    timing = timing_records(qp.timing)
    values = {}
    for family, row in run["families"].items():
        values[family] = {
            "weighted": None, "j": row["j"], "psnr": row["psnr_yuv"],
            "psnr_y": row.get("psnr_y"), "vmaf": row["vmaf_v1"],
            "ms_ssim": row["ms_ssim"], "xpsnr": row.get("xpsnr_yuv"),
            "iqr": [row["lo"], row["hi"]] if row["n"] > 1 else None,
            "clips_scored": row["n"], "clips": len(run["clips"]),
            "flagged": row["n"] < len(run["clips"]),
            "chained": 0, "rate_invalid_points": 0,
            "fps": {platform: (timing[platform]["points"].get(family) or {}).get("fps")
                    if platform in timing else None for platform in PLATFORMS}}
    xpsnr_measured = any(v["xpsnr"] is not None for v in values.values())
    values[run["anchor"]] = {**{k: 0.0 for k in QP_METRICS},
                             "xpsnr": 0.0 if xpsnr_measured else None,
                             "weighted": None, "iqr": None, "clips_scored": len(run["clips"]),
                             "clips": len(run["clips"]), "flagged": False, "chained": 0,
                             "rate_invalid_points": 0,
                             "fps": {platform: (timing[platform]["points"].get(run["anchor"])
                                                or {}).get("fps") if platform in timing
                                     else None for platform in PLATFORMS}}
    return {"id": qp.id, "clipset": qp.clipset, "zero": run["anchor"], "rate_mode": "qp",
            "clips": len(run["clips"]), "frames": run["frames"], "points": run["points"],
            "build_commit": run["build_commit"], "condition": qp.condition,
            "source": [f"docs/results/{qp.data}",
                       *(f"docs/results/{qp.timing[p]}" for p in timing)],
            "speed": speed_notes(timing),
            "size_range": size_range([(c["width"], c["height"]) for c in run["clips"]]),
            "lens_names": {}, "metrics": with_xpsnr(list(QP_METRICS), values),
            "values": values}


#: The chart views' clip sets: (site clip-set id, chart markdown that lists its
#: excluded clips, the clip set the chart measured; None: the development clips).
CLIP_TABLES = tuple((view.clipset, view.stem, view.clips) for view in CHART_VIEWS)
EXCLUDED_CLIP = re.compile(r"^- \*\*([^*]+)\*\* \([^)]*\): (.*?)\.?$")


def clips_data() -> dict:
    """The clips behind each chart view (the clip sets the charts measured, the
    exclusions their markdown lists) and the fixed-QP chart's CTC sequences."""
    from .chart import chart_clips
    from .ctc.conditions import AOM_LD
    sets = {}
    for clipset, stem, file in shown_clip_tables():
        excluded = {}
        markdown = RESULTS / f"{stem}.md"
        if markdown.is_file():
            excluded = {m.group(1): m.group(2) for line in markdown.read_text().splitlines()
                        if (m := EXCLUDED_CLIP.match(line))}
        spec = str(load_paths().clips / file) if file else None
        sets[clipset] = [{"name": c.name, "dataset": credit(c.family),
                          "width": c.width, "height": c.height, "fps": c.fps,
                          "start_frame": c.start_frame, "frames": DEFAULT_FRAMES,
                          "class": c.content_class, "scored": c.name not in excluded,
                          "left_out_reason": excluded.get(c.name)}
                         for c in chart_clips(spec)]
    for qp in filter(lambda q: shown(q.clipset), SAMPLE_QP_VIEWS):
        sample = RESULTS / qp.data
        if sample.is_file():
            sets[qp.id] = [c for c in sets[qp.clipset] if c["name"] in {
                clip["clip"] for clip in json.loads(sample.read_text())["clips"]}]
    sets["ctc"] = [{"name": q.name, "dataset": f"AOM CTC v8, class {q.sequence_class}",
                    "width": q.width, "height": q.height, "fps": round(q.fps_num / q.fps_den, 3),
                    "start_frame": 0, "frames": AOM_LD.frames, "class": q.sequence_class,
                    "scored": True, "left_out_reason": None} for q in AOM_LD.sequences]
    return {"source": [*(f"docs/results/{stem}.md" for _, stem, _ in shown_clip_tables()),
                       "eval/nceval/ctc/sequences.py"], "sets": sets, "datasets": datasets_data(),
            "counts": {k: {"clips": len(v), "scored": sum(c["scored"] for c in v),
                           "left_out": sum(not c["scored"] for c in v)} for k, v in sets.items()}}


def shown_clip_tables() -> list[tuple[str, str, str | None]]:
    return [table for table in CLIP_TABLES if shown(table[0])]


def datasets_data() -> dict:
    """Each published outside dataset's wording, credit, licence note and selection facts
    (stratum count, clips chosen, the mix) for the pages."""
    out = {}
    for clipset, d in DATASETS.items():
        if not d.published:
            continue
        selection = json.loads((REPO / d.selection).read_text())
        out[clipset] = {"name": d.name, "short": d.short, "about": d.about,
                        "sample_rule": d.sample_rule,
                        "credit": d.credit, "url": d.url, "licence": d.licence, "note": d.note,
                        "strata": len(selection["strata"]), "clips": selection["count"],
                        "candidates": selection["candidates"], "mix": selection["mix"],
                        "stratified_by": ["motion", "lighting", "environment"]}
    return out


def latest_rc_cost() -> Path:
    return sorted(RESULTS.glob(RC_COST_GLOB))[-1]


#: The CBR views: each carries the buffer statement's pointer in its caption (owner,
#: 2026-11-21: published as measured, the difference stated plainly).
CBR_VIEW_IDS = frozenset(v.id for v in CHART_VIEWS)

def chart_data() -> dict:
    views, labels = [], {}
    for view in filter(lambda v: shown(v.clipset), CHART_VIEWS):
        data, names = chart_view(view)
        views.append(data)
        labels.update({k: v for k, v in names.items() if k not in labels})
    cbr_families = {f for v in views for f in v["values"]}
    sample_views = [qp for qp in SAMPLE_QP_VIEWS if shown(qp.clipset)]
    views += [v for v in (fixed_qp_view(), *map(sample_qp_view, sample_views)) if v]
    plan = json.loads((RESULTS / TIMING_PLAN).read_text())
    # The plan is the next timing's: its commands describe the published speeds only when
    # the published records timed the same mode (2026-12-01: the pages showed the plan's CBR
    # commands as "the same CBR mode" beside speeds timed at fixed QP).
    published = timed_on(cbr_timing()["x86"])
    timing = timing_commands(plan) if plan.get("rate_mode") == published["rate_mode"] else {}
    families = sorted({f for v in views for f in v["values"]})
    points = {}
    for family in families:
        if family in LENS_ONLY:
            points[family] = {**LENS_ONLY[family], "cbr_command": None, "timing": None,
                              "timing_is_twin": False}
            continue
        # a family only the fixed-QP lens has (no CBR chart row): the chart's own name
        info = describe(family, labels.get(family)
                        or dict(OURS + LENS_REFERENCES).get(family, family))
        info["cbr_command"] = cbr_command(family) if family in cbr_families else None
        info["timing"] = timing.get(family) or timing.get(family.partition(TUNE_SEPARATOR)[0])
        info["timing_is_twin"] = family not in timing and info["timing"] is not None
        points[family] = info
    not_measured = not_measured_marks()
    timing_builds = {name: timed_builds(record) for name, record in cbr_timing().items()
                     if timed_builds(record)}
    for view in views:
        view["not_measured"] = not_measured.get(view["id"], {})
        view["measured"] = view_measured(view, timing_builds)
        if view["id"] in CBR_VIEW_IDS:  # the pages link the heading to buffer_note.PAGE
            view["measured"]["buffer_note"] = {"caption": buffer_note.caption(),
                                               "link": buffer_note.HEADING,
                                               "href": buffer_note.PAGE}
    platforms = {name: record.get("platform", "") for name, record in cbr_timing().items()}
    return {
        "buffer_note": buffer_note.statement(),
        "clipsets": {k: v for k, v in CLIPSETS.items() if shown(k)}, "datasets": datasets_data(),
        "codecs": CODEC_NAMES, "codec_order": list(CODEC_ORDER),
        "platforms": platforms, "points": points, "views": views,
        # a machine whose one session timed all our points at one build says which
        "timing_builds": timing_builds,
        "ladder_kbps": list(CHART_LADDER_KBPS), "low_ladder_kbps": list(LOW_LADDER_KBPS),
        "upper_ladder_kbps": list(UPPER_LADDER_KBPS),
        "rate_regimes": [{"key": r.key, "label": r.label, "low_kbps": r.low_kbps,
                          "high_kbps": r.high_kbps} for r in RATE_REGIMES],
        "buffer_ms": BUFFER_MS, "frames": DEFAULT_FRAMES,
        "example": {"kbps": EXAMPLE_KBPS, "width": EXAMPLE_CLIP.width,
                    "height": EXAMPLE_CLIP.height, "fps": EXAMPLE_CLIP.fps},
        "timing_clips_kbps": plan["clips"], "timing_frames": plan["frames"],
        # what the published speed records actually timed (the plan above is the next timing's)
        "timed_on": published,
        "other_tools": other_tool_versions(),
    }


def timed_on(record: dict) -> dict:
    """What a speed record timed, as the headline states it: a fixed-QP record (clips: a list,
    one rung) or a CBR record of the quality encodes (clips: {clip@kbps: kbps})."""
    clips = record["clips"]
    if isinstance(clips, dict):
        return {"rate_mode": record.get("rate_mode", "cbr"), "frames": record["frames"],
                "encodes": len(clips), "clips": len({k.split("@")[0] for k in clips})}
    return {"rate_mode": "qp", "frames": record["frames"], "encodes": len(clips),
            "clips": len(clips), "rung_kbps": record["rung_kbps"]}


def other_tool_versions() -> dict[str, str]:
    """openh264, HM and VVenC versions (VERSIONS_FILE, LENS_TOOL_VERSIONS)."""
    pinned = dict(line.split("=", 1) for line in VERSIONS_FILE.read_text().splitlines()
                  if line and not line.startswith("#") and "=" in line)
    return {"openh264": pinned["OPENH264_REF"], **LENS_TOOL_VERSIONS}


# --- the other pages' tables ------------------------------------------------------------------

def hardware_data() -> dict:
    rows = read_csv(RESULTS / HARDWARE_CSV)
    return {"source": [f"docs/results/{HARDWARE_CSV}"], "measured": measured(HARDWARE_CSV), "rows": [
        {"family": r["family"], "label": r["label"], "j": number(r["bd_j_pct"]),
         "psnr": number(r["bd_psnr_yuv_pct"]), "vmaf": number(r["bd_vmaf_v1_pct"]),
         "fps_aggregate": number(r["fps_aggregate"]),
         "aggregate_streams": int(r["aggregate_streams"]),
         "fps_1stream": number(r["fps_encode_1stream"]), "clips": int(r["clips"]),
         "chained": int(r["clips_chained"])} for r in rows]}


def rc_cost_data() -> dict:
    path = latest_rc_cost()
    rows = read_csv(path)
    out = []
    for r in rows:
        out.append({"line": r["line"], "test": r["test"], "anchor": r["anchor"],
                    "j": number(r["bd_j"]), "psnr": number(r["bd_psnr_yuv"]),
                    "vmaf": number(r["bd_vmaf_v1"]), "ms_ssim": number(r["bd_ms_ssim"]),
                    "clips": int(r["clips"])})
    first = rows[0]
    return {"source": [f"docs/results/{path.name}"], "measured": measured(path.name),
            "build_commit": first["binary_commit"][:8],
            "ladder_kbps": first["ladder_kbps"], "frames": int(first["frames"]), "rows": out}


def buffer_data(chart: dict) -> dict:
    """The buffer page (buffer.html): what each encoder is asked for (with its harness
    command line from the chart data), the buffer-use report (nceval.buffer_use), our
    position and its cost (nceval.buffer_note)."""
    report = buffer_note.report()
    views = {v["id"]: v for v in chart["views"]}
    return {"source": [buffer_note.report_path(), buffer_note.cost_path(),
                       "eval/nceval/buffer_note.py"],
            "measured": measured(Path(buffer_note.report_path()).stem),
            "heading": buffer_note.HEADING, "statement": buffer_note.statement(),
            "buffer_ms": BUFFER_MS, "position": buffer_note.POSITION, "cost": buffer_note.cost(),
            "cost_sentence": buffer_note.cost_sentence(),
            "requests": [{"encoders": who, "family": family, "note": note,
                          "command": chart["points"][family]["cbr_command"],
                          "label": chart["points"][family]["label"]}
                         for who, family, note in buffer_note.REQUESTS],
            "limits": report["limits"], "rate_floor_pct": report["rate_floor_pct"],
            "frames": report["frames"], "date": report["date"],
            "unbounded": list(buffer_note.UNBOUNDED_REFERENCES),
            "labels": {f: p["label"] for f, p in chart["points"].items()},
            "views": [{**v, "title": chart["clipsets"][v["clipset"]].split(":")[0],
                       "measured_clips": views[v["view"]]["clips"]}
                      for v in report["views"] if v["view"] in views]}


def svc_data() -> dict:
    rows = read_csv(RESULTS / SVC_CSV)
    return {"source": [f"docs/results/{SVC_CSV}"], "measured": measured(SVC_CSV), "rows": [
        {"family": r["family"], "label": r["label"], "ours": r["ours"] == "1",
         "j": number(r["bd_j_op0_pct"]), "psnr": number(r["bd_psnr_yuv_pct"]),
         "vmaf": number(r["bd_vmaf_v1_pct"]),
         "iqr": [number(r["iqr_low_pct"]), number(r["iqr_high_pct"])],
         "base_j": number(r["base_bd_j_pct"]), "base_share": number(r["base_share"]),
         "op180_j": number(r["op180_bd_j_pct"]),
         "fps": {"jetson": number(r["fps_jetson_est"]), "x86": number(r["fps_x86_est"])},
         "clips": int(r["clips_scored"])} for r in rows]}


def wasm_data() -> dict:
    """Browser-build speed per codec, direction, preset and size: frame-weighted over
    the clips (decode: decode alone; encode: the demo's whole encode call), with the
    native build's fps on the same streams."""
    rows = [r for r in read_csv(RESULTS / WASM_CSV)
            if r["module"] == WASM_MODULE and r["control"] == "0"]
    groups: dict[tuple, list[dict]] = {}
    for r in rows:
        groups.setdefault((r["direction"], r["codec"], r["preset"], r["res"]), []).append(r)
    out = []
    for (direction, codec, preset, res), group in sorted(groups.items()):
        frames = sum(int(r["frames"]) for r in group)
        if direction == "decode":
            wasm_ms = sum(int(r["frames"]) * float(r["wasm_decode_ms"]) for r in group)
        else:
            wasm_ms = sum(int(r["frames"]) * 1000 / float(r["wasm_fps"]) for r in group)
        native_ms = sum(int(r["frames"]) * 1000 / float(r["native_fps"]) for r in group)
        builds = sorted({r["build"] for r in group})
        out.append({"direction": direction, "codec": codec, "preset": preset or None,
                    "res": res, "clips": len(group), "builds": builds,
                    "wasm_fps": round(frames * 1000 / wasm_ms, 1),
                    "native_fps": round(frames * 1000 / native_ms, 1)})
    return {"source": [f"docs/results/{WASM_CSV}"], "measured": measured(WASM_CSV),
            "module": WASM_MODULE, "rows": out}


def window_data() -> dict:
    """BD per metric with 95% intervals over 150 and 600 frames on the same sources,
    against x264 medium at both tunings, and the 600-frame rate record."""
    metrics = ("j", "psnr_yuv", "vmaf_v1", "ms_ssim")

    def block(row: dict[str, str]) -> dict:
        return {m: [number(row[f"{m}_pct"]), number(row[f"{m}_lo"]), number(row[f"{m}_hi"])]
                for m in metrics}

    out: dict = {"source": [], "families": {}}
    for span, stem in WINDOW_FILES.items():
        for zero, suffix in ((DEFAULT_ZERO, "bd"), (TUNED_ZERO, "alt_anchor")):
            path = INDEPENDENT / f"{stem}-{suffix}.csv"
            out["source"].append(f"docs/results/{path.relative_to(RESULTS)}")
            for r in read_csv(path):
                if suffix == "bd" and r["group"] != WINDOW_GROUP:
                    continue
                if suffix == "alt_anchor" and r["anchor"] != TUNED_ZERO:
                    continue
                entry = out["families"].setdefault(r["family"], {})
                entry.setdefault(span, {})[zero] = block(r)
                if suffix == "bd":
                    out.setdefault("clips", int(r["clips"]))
    rate = INDEPENDENT / f"{WINDOW_FILES['long']}-rate.csv"
    out["source"].append(f"docs/results/{rate.relative_to(RESULTS)}")
    for r in read_csv(rate):
        entry = out["families"].setdefault(r["family"], {})
        entry["rate_long"] = {"ratio_median": number(r["ratio_median"]),
                              "points": int(r["points"]),
                              "points_over_buffer": int(r["points_over_buffer"])}
    labels = {f: describe(f, f)["owner"] for f in out["families"]}
    out["owners"] = labels
    out["measured"] = measured(f"{INDEPENDENT.name}/{WINDOW_FILES['long']}")
    return out


# --- decoder speed against the established decoders ---------------------------------------------

DECODER_DIR = RESULTS / "decoder-speed-2026-11-23"
#: Each platform's run: tools/dev/decoder_speed.py's record, {"stream|codec|decoder": {"seconds":
#: every pass, "frames": n, "t": median seconds, "rss": peak KiB}}, both sides in process and
#: single-threaded. None: a platform with no in-process run (its row cells say NOT_MEASURED).
DECODER_RUNS = {"x86": "x86.json", "jetson": "jetson.json"}
#: What the page shows where the in-process record has no time.
NOT_MEASURED = "not measured in process"
#: The reference decoder each codec is compared with in process; VP9 and VVC also show FFmpeg's.
DECODER_REFERENCES = {"h264": "ffmpeg", "hevc": "ffmpeg", "av1": "dav1d", "vp9": "vpxdec",
                      "vvc": "vvdec", "av2": "avmdec"}
DECODER_NAMES = {"ffmpeg": "FFmpeg", "dav1d": "dav1d (through libavcodec)", "vpxdec": "libvpx (vpxdec's library)",
                 "vvdec": "VVdeC", "avmdec": "AVM (avmdec's library)",
                 "dav2d": "dav2d"}
SECOND_REFERENCE = {"vp9": "ffmpeg", "vvc": "ffmpeg", "av2": "dav2d"}
OURS_DECODER = "ours"

#: The streams' labels on the page, by file stem (without the codec and container suffixes).
STREAM_LABELS = {
    "crowd_mot17_09.600k": "ours 720p crowd 600k", "crowd1080.3000k.ours": "ours 1080p 3M",
    "crowd1080.3000k.x264": "x264 CABAC 1080p 3M",
    "openh264_cabac_1080p.3000k": "openh264 CABAC 1080p 3M",
    "crowd1080.3000k.svt": "SVT M10 1080p 3M", "svt720_p8_1000k": "SVT p8 720p 1M",
    "aom720_good4_1000k": "libaom good 720p 1M", "crowd1080.3000k.vpxenc": "vpxenc 1080p 3M",
    "novatek-bodycam-2460x1848-1s": "Novatek 2460x1848", "x265-1080p-b": "x265 1080p B",
    "x265-4k-b": "x265 4K B", "cam150.axis-m5074-720p": "Axis 720p camera",
    "cam150.axis-p1375e-1080p": "Axis 1080p camera", "cam150.axis-p3267lv-5mp": "Axis 5MP camera",
    "cam150.hanwha-qnvc9011r-4k": "Hanwha 4K camera",
}
STREAM_SUFFIXES = (".ivf", ".264", ".hevc", ".vvc")


def stream_label(name: str, codec: str) -> str:
    stem = name
    for suffix in STREAM_SUFFIXES:
        stem = stem.removesuffix(suffix)
    return STREAM_LABELS[stem.removesuffix(f".{codec}")]


def decoder_times() -> dict[tuple[str, str], dict[str, dict[str, float]]]:
    """(codec, stream label) -> platform -> decoder -> median ms per frame."""
    times: dict[tuple[str, str], dict[str, dict[str, float]]] = {}
    for platform, run in DECODER_RUNS.items():
        if run is None:
            continue
        for key, entry in json.loads((DECODER_DIR / run).read_text()).items():
            name, codec, decoder = key.split("|")
            ms = entry["t"] * 1000 / entry["frames"]
            times.setdefault((codec, stream_label(name, codec)), {}).setdefault(platform, {})[decoder] = ms
    return times


def decoder_data() -> dict:
    """Our decoders against the reference decoders, ms per frame, single-threaded, both timed
    in process; a cell with no in-process time is None (the page shows NOT_MEASURED)."""
    rows = []
    for (codec, label), platforms in sorted(decoder_times().items(),
                                            key=lambda kv: (CODEC_ORDER.index(kv[0][0]), kv[0][1])):
        ref, second = DECODER_REFERENCES[codec], SECOND_REFERENCE.get(codec)
        row = {"codec": codec, "stream": label, "reference": DECODER_NAMES[ref],
               "second_reference": DECODER_NAMES[second] if second else None}
        for platform in DECODER_RUNS:
            ms = platforms.get(platform, {})
            ours, theirs = ms.get(OURS_DECODER), ms.get(ref)
            other = ms.get(second) if second else None
            row[platform] = None if ours is None else {
                "ours_ms": round(ours, 2), "ref_ms": None if theirs is None else round(theirs, 2),
                "ratio": None if theirs is None else round(ours / theirs, 2),
                "second_ms": None if other is None else round(other, 2),
                "second_ratio": None if other is None else round(ours / other, 2)}
        rows.append(row)
    return {"source": [f"docs/results/{DECODER_DIR.name}/{name}" for name in
                       (*filter(None, DECODER_RUNS.values()), "README.md")],
            "measured": measured(DECODER_DIR.name), "not_measured": NOT_MEASURED,
            "measured_by_platform": {platform: measured(f"{DECODER_DIR.name}/{run}") if run
                                     else {"caption": f"Our decoders and the references: {NOT_MEASURED}."}
                                     for platform, run in DECODER_RUNS.items()},
            "rows": rows}


# --- the browser build against ffmpeg.wasm -------------------------------------------------------

WASM_YARDSTICK = RESULTS / "wasm-yardstick-2026-11-23" / "wasm.json"
WASM_YARDSTICK_BUILD = "1da4349e"
OURS_WASM, FFMPEG_WASM = "ours-wasm", "ffmpeg.wasm"
#: Each encode run's chart family (its label on the page).
WASM_ENCODE_FAMILIES = {
    "h264": "nanocodec-h264", "h264-fast": "nanocodec-h264@fast",
    "hevc-fast": "nanocodec-hevc@fast", "vp9": "nanocodec-vp9",
    "av1-fast": "nanocodec-av1@fast",
    "x264 veryfast": "x264-veryfast", "x264 ultrafast": "x264-ultrafast",
}
#: Decode streams by file stem, in the decoder close-out's labels.
WASM_DECODE_STREAMS = {
    "axis720.cam": "Axis 720p camera", "crowd_mot17_09.600k": "ours 720p crowd 600k",
    "crowd1080.3000k.x264": "x264 CABAC 1080p 3M", "crowd1080.3000k.ours": "ours 1080p 3M",
    "crowd1080.3000k.vpxenc": "vpxenc 1080p 3M",
}


def best_ms(runs: list[dict], ours: bool, key: str, ffmpeg_key: str = "ms") -> float:
    """Best round in ms per frame: ours report it, ffmpeg.wasm reports a total (`ms`: its
    whole run, start-up included; `decode_ms`: its decode calls alone) and the frame count."""
    return min(r[key] if ours else r[ffmpeg_key] / r["frames"] for r in runs)


def wasm_stream_label(name: str, codec: str) -> str:
    stem = name
    for suffix in STREAM_SUFFIXES:
        stem = stem.removesuffix(suffix)
    return WASM_DECODE_STREAMS[stem.removesuffix(f".{codec}")]


def wasm_yardstick_data(chart: dict) -> dict:
    """Our browser module against ffmpeg.wasm (one thread; compiler SIMD128 only), the same
    session: encode speed with each run's achieved rate, and decode time per stream. No
    quality: the chart's BD-J comes from other encodes (other clips and build), and these
    single-rate encodes have no BD of their own."""
    record = json.loads(WASM_YARDSTICK.read_text())
    runs, settings = record["res"], record["encode_settings"]
    encode, decode = [], []
    for key, rounds in runs.items():
        parts = key.split("|")
        if parts[0] == "enc":
            _, name, who = parts
            family = WASM_ENCODE_FAMILIES[name]
            ms = best_ms(rounds, who == OURS_WASM, "encode_ms_per_frame", "encode_ms")
            kbps = statistics.median(r["achieved_kbps"] if who == OURS_WASM else
                                     r["outBytes"] * 8 * settings["fps"] / r["frames"] / 1000
                                     for r in rounds)
            encode.append({"name": name, "family": family, "label": chart["points"][family]["label"],
                           "module": who, "ms": round(ms, 2), "fps": round(1000 / ms, 1),
                           "achieved_kbps": round(kbps)})
    by_stream: dict[tuple[str, str], dict[str, float]] = {}
    for key, rounds in runs.items():
        parts = key.split("|")
        if parts[0] == "dec":
            _, codec, name, who = parts
            ms = best_ms(rounds, who == OURS_WASM, "decode_ms_per_frame", "decode_ms")
            by_stream.setdefault((codec, wasm_stream_label(name, codec)), {})[who] = ms
    for (codec, label), ms in sorted(by_stream.items(),
                                     key=lambda kv: (CODEC_ORDER.index(kv[0][0]), kv[0][1])):
        ours, theirs = ms.get(OURS_WASM), ms.get(FFMPEG_WASM)
        decode.append({"codec": codec, "stream": label, "ours_ms": round(ours, 2),
                       "ref_ms": round(theirs, 2), "ratio": round(ours / theirs, 2)})
    encode.sort(key=lambda r: -r["fps"])
    return {"source": [f"docs/results/{WASM_YARDSTICK.relative_to(RESULTS)}"],
            "build": WASM_YARDSTICK_BUILD, "measured": measured(WASM_YARDSTICK.parent.name),
            "encode_settings": settings,
            "encode": encode, "decode": decode}


# --- coverage: every view has every shipped preset ---------------------------------------

def not_measured_marks() -> dict[str, dict[str, str]]:
    return json.loads(NOT_MEASURED_FILE.read_text()) if NOT_MEASURED_FILE.is_file() else {}


def coverage_problems(chart: dict) -> list[str]:
    """Each view's shipped presets (plotted.own_names) that it neither measured nor
    marks as not measured, and each mark the view no longer needs."""
    shipped = own_names()
    problems = []
    for view in chart["views"]:
        values, marked = view["values"], view.get("not_measured", {})
        problems += [f"view {view['id']}: shipped preset {f} is missing (measure it, or say why "
                     f"in {NOT_MEASURED_FILE.relative_to(REPO)})"
                     for f in shipped if f not in values and f not in marked]
        problems += [f"view {view['id']}: {f} is marked not measured but "
                     + ("is measured" if f in values else "is not a shipped preset")
                     + f": remove it from {NOT_MEASURED_FILE.relative_to(REPO)}"
                     for f in marked if f in values or f not in shipped]
    return problems


# --- writing and checking ------------------------------------------------------------------

def outputs() -> dict[Path, str]:
    """Every generated file and its content."""
    chart = chart_data()
    data = {"chart.json": chart, "clips.json": clips_data(),
            "hardware.json": hardware_data(), "rc-cost.json": rc_cost_data(),
            "buffer.json": buffer_data(chart),
            "wasm-yardstick.json": wasm_yardstick_data(chart),
            "svc.json": svc_data(), "wasm.json": wasm_data(), "window.json": window_data(),
            "decoders.json": decoder_data()}
    files = {SITE_DATA / name: json.dumps(value, indent=1, ensure_ascii=False) + "\n"
             for name, value in data.items()}
    for name, source in DOCS_SOURCES.items():
        files[DOCS_EXAMPLES / name] = (REPO / source).read_text()
    return files


def stale(files: dict[Path, str]) -> list[Path]:
    return [p for p, text in files.items() if not p.is_file() or p.read_text() != text]


#: Paths (repository-relative prefixes) the generated files are computed from:
#: the result files, the harness code that names families and command lines,
#: the presets and the example sources.
INPUTS = ("docs/results/", "eval/nceval/", "crates/nc-encoder/presets/", "web/results/data/",
          "web/docs/examples/", *DOCS_SOURCES.values())


def inputs_changed(ref: str) -> bool:
    """Whether a path in INPUTS differs between ref and the work tree's HEAD."""
    changed = subprocess.run(["git", "diff", "--name-only", "--no-renames", ref, "HEAD"], cwd=REPO,
                             check=True, capture_output=True, text=True).stdout.split()
    return any(path.startswith(INPUTS) for path in changed)


def main(argv: list[str] | None = None) -> None:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--check", action="store_true",
                        help="exit 1 if a generated file is out of date; write nothing")
    parser.add_argument("--unpublished-paths", action="store_true",
                        help="print the held-back datasets' result files (git pathspec globs), "
                             "one per line, for the public mirror; write nothing")
    parser.add_argument("--changed-since", metavar="REF",
                        help="do nothing unless an input (INPUTS) changed since REF")
    args = parser.parse_args(argv)
    if args.unpublished_paths:
        print("\n".join(unpublished_paths()))
        return
    if args.changed_since and not inputs_changed(args.changed_since):
        return
    files = outputs()
    out_of_date = stale(files)
    if args.check:
        for path in out_of_date:
            print(f"out of date: {path.relative_to(REPO)} (run python3 -m nceval.site)")
        coverage = (coverage_problems(json.loads(files[SITE_DATA / "chart.json"]))
                    + provenance_problems(files))
        for problem in coverage:
            print(problem)
        sys.exit(1 if out_of_date or coverage else 0)
    for path in out_of_date:
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(files[path])
        print(f"wrote {path.relative_to(REPO)}")


if __name__ == "__main__":
    main()
