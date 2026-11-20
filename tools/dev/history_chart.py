#!/usr/bin/env python3
"""The headline chart's history: one build per day, re-measured under today's protocol.

The results site's headline chart (view `fresh-psnr`: BD-J against x264 medium --tune
psnr on the held-out fresh clips, x86 fps on the c8a) changed its clip set, zero line,
timing machine and preset names several times, so the dated chart files are not
comparable. This tool re-measures the last integration commit of each day with the
chart's own engine (nceval.chart: the real-use CBR ladder, low rungs, class-balanced
BD-J, our reconstruction scored, streamed) on a fixed slice of the fresh clips, and
estimates each build's x86 speed from instruction counts:

  slice    choose the slice once (SLICE_PER_CLASS clips per content class, within a
           class by a hash of the name) into OUT/slice.json.
  measure  one day's Default point of every codec on the slice (the real-use ladder;
           the zero line's points are the chart's, cached). `--low` adds the low rungs
           once every day's ladder is cached (the chart's rule: the clips where some
           point lacks a reliable overlap with the zero line, plus those the published
           chart gave low rungs).
  scan     one day's timing quantizers: anchor_chart_timing.py's scan of each codec's
           Default on the chart's three timing clips (fixed QP closest to the 600 kbps
           rung), into the work directory.
  count    callgrind instruction counts of those timing commands (and of the published
           chart's own timing commands on the calibration build).
  report   OUT/history.json: per day and codec, BD-J over the clips every point
           shares (nceval.chart.anchor_points over every day's points at once) and
           the estimated x86 fps: per timing clip, the published c8a time of the
           calibration build (release 0.4.0) scaled by the build's instructions over
           the calibration build's, then 1000 / geometric mean, as the chart does.

Builds are plain release builds of each commit (`--builds DIR`: DIR/<commit>/nanocodec),
made on the build box from `git archive` of each commit's crates, manifests and presets
(`cargo build --release -p nc-cli|nanocodec-cli` with NC_BUILD_COMMIT set, so each binary is
stamped with its commit; the 2026-11-10 build predates the stamp). Old builds that lack an
option the harness passes run through `compat_wrapper`. Our points are each codec's Default (no --preset), which every
build has. Output: docs/results/history-2026-11-20/ (the page: web/results/history.html).

    python3 tools/dev/history_chart.py slice
    python3 tools/dev/history_chart.py measure --day 2026-11-10 --builds DIR [--low]
    python3 tools/dev/history_chart.py scan --day 2026-11-10 --builds DIR
    python3 tools/dev/history_chart.py count --day 2026-11-10 --builds DIR
    python3 tools/dev/history_chart.py report --builds DIR
    python3 tools/dev/history_chart.py frames     # PNG per day, GIF and MP4 from the page
"""

from __future__ import annotations

import argparse
import functools
import hashlib
import http.server
import json
import math
import os
import re
import shutil
import subprocess
import sys
import tempfile
import threading
from concurrent.futures import ThreadPoolExecutor
from dataclasses import replace
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO / "eval"))
sys.path.insert(0, str(Path(__file__).resolve().parent))

from nceval import chart  # noqa: E402
from nceval.cbr import Family  # noqa: E402
from nceval.clips import Clip  # noqa: E402
from nceval.config import load_paths  # noqa: E402
from nceval.gatepolicy import EVALUATION_GATE  # noqa: E402
from nceval.realuse import DEFAULT_FRAMES, Runner, main_clips, own_family  # noqa: E402
from nceval.slots import cpu_slots  # noqa: E402

DATA = Path(os.environ.get("NC_DATA_ROOT", Path.home() / "nanocodec-data"))
OUT = REPO / "docs" / "results" / "history-2026-11-20"
WORK = DATA / "work" / "history-anim"
#: The last integration-branch commit of each UTC day (git log --first-parent --before),
#: from the first with CBR rate control: 2026-11-06's build (d9a7a04d8) takes only --qp.
DAYS = (
    ("2026-11-07", "e9e1c0cb6"), ("2026-11-08", "2ff69c9ad"), ("2026-11-09", "adaa8531b"),
    ("2026-11-10", "0f9a76433"), ("2026-11-11", "31d1a4809"), ("2026-11-12", "f4680a7a1"),
    ("2026-11-13", "f29b59338"), ("2026-11-14", "10844b79c"), ("2026-11-15", "594793b33"),
    ("2026-11-16", "2860f897e"), ("2026-11-17", "1f85eff44"), ("2026-11-18", "891c3f8a0"),
    ("2026-11-19", "da018cbbf"), ("2026-11-20", "5d33d7e2a"),
)
#: The build whose published c8a times (docs/results/bd-vs-speed-timing-x86.json: release
#: 0.4.0) turn instruction counts into fps; its timing commands are the plan's.
CALIBRATION = "c9cff89f"
CODECS = ("h264", "hevc", "vvc", "av1", "vp9", "av2")
#: Days whose build codes only some of its codecs on the slice: on 2026-11-07 HEVC and AV1
#: refuse sizes that are not multiples of 8 (960x540, most of the slice), and a refused
#: point would drop its clip for every point (anchor_points), so that day is H.264 only.
DAY_CODECS = {"2026-11-07": ("h264",)}
ZERO = "x264-medium~psnr"
FRESH = "independent_fresh_2026-11-13.json"
#: Clips per content class in the slice (the fresh set has 36-42 of each of crowd, pan
#: and static, 13 bodycam and 8 low-light ones). Class-balanced BD-J weights classes
#: equally, so the small classes keep enough clips to mean something.
SLICE_PER_CLASS = {"crowd": 6, "pan": 6, "static": 6, "bodycam": 5, "lowlight": 5}
TIMING_PLAN = REPO / "docs" / "results" / "bd-vs-speed-plan.json"
TIMING_FRAMES = 150
CALIBRATION_RELEASE = "0.4.0"
#: The headline view, its data (labels, owners, the references' c8a fps) and the page's copy.
VIEW = "fresh-psnr"
SITE_CHART = REPO / "web" / "results" / "data" / "chart.json"
PAGE_DATA = REPO / "web" / "results" / "data" / "history.json"
CAPTIONS = OUT / "captions.json"
#: Agent families as the commit trailers name them (first match wins); a commit without
#: one of these trailers is counted as `unmarked`.
AGENT_TRAILERS = (("Claude", r"^(Co-Authored-By: Claude|Claude-Session:)"),
                  ("Codex", r"^(Co-Authored-By: (OpenAI )?Codex|Assisted-by: OpenAI Codex)"),
                  ("Gemini", r"^(Co-Authored-By|Assisted-by):.*Gemini"))
COMMIT_MARK = "\x1ecommit\x1e"
#: The repository's first commit (421c8142d): the first frame's activity counts from it.
FIRST_COMMIT_DAY = "2026-11-06"
ZERO_LABEL = "x264 medium --tune zerolatency,psnr"
#: The animation: frame width (px), seconds per day, and the last day's extra hold.
FRAME_WIDTH = 1000
FRAME_SECONDS = 1
LAST_FRAME_HOLD = 3
TIMING_X86 = REPO / "docs" / "results" / "bd-vs-speed-timing-x86.json"
#: The build before 2026-11-11 has no --display-recon: it writes the same pictures with
#: --recon (no frame drops or holds without --frame-drop, one layer, no reordering).
#: It also seeks in its input, which the harness streams through a pipe.
DISPLAY_RECON = "--display-recon"
OLD_RECON = "--recon"
#: Flags the harness passes that builds before 2026-11-08 lack (compat_wrapper).
LAYERS_FLAG = "--temporal-layers"
TIMES_FLAG = "--timestamps-out"
LOAN_COLUMN = "key_loan_bits"


def day_commit(day: str) -> str:
    return dict(DAYS)[day]


def binary(builds: Path, commit: str) -> Path:
    """The commit's CLI, wrapped when it predates --display-recon (`compat_wrapper`)."""
    path = builds / commit / "nanocodec"
    if not path.is_file():
        raise SystemExit(f"no build of {commit} at {path}")
    return path if DISPLAY_RECON in encode_usage(path) else compat_wrapper(path)


def encode_usage(tool: Path) -> str:
    """`nanocodec --help` (on stdout or stderr, by build)."""
    done = subprocess.run([str(tool), "--help"], capture_output=True, text=True)
    return done.stdout + done.stderr


def compat_wrapper(path: Path) -> Path:
    """A script running `path` with --display-recon spelled --recon and a piped --input
    first copied to a file under WORK (removed when the encode ends). For a build before
    2026-11-08 it also drops `--temporal-layers 1` (one layer was all such a build coded)
    and writes --timestamps-out itself (every input frame coded at nominal times: such a
    build had no frame drop or hold); before the rate log's key_loan_bits column
    (98663eae4, 2026-11-08) it adds that column as 0, so a key loan such a build carried at
    the end counts as overshoot (rate validity only; BD uses the achieved rate). It names the binary's SHA-256, so its own bytes (the
    measurement caches' key for a build without a --version stamp) identify the binary it
    runs."""
    digest = hashlib.sha256(path.read_bytes()).hexdigest()
    usage = encode_usage(path)
    layers, times = LAYERS_FLAG not in usage, TIMES_FLAG not in usage
    loan = LOAN_COLUMN.encode() not in path.read_bytes()
    adapted = "".join([f", without {LAYERS_FLAG}" if layers else "",
                       f", {TIMES_FLAG} written here" if times else "",
                       f", {LOAN_COLUMN} 0 added to --rate-log" if loan else ""])
    wrapper = path.with_name("nanocodec-compat")
    loop_extra = (f"""  if [ "$previous" = {LAYERS_FLAG} ]; then [ "$a" = 1 ]; previous=$a; continue; fi
  if [ "$a" = {LAYERS_FLAG} ]; then previous=$a; continue; fi
""" if layers else "") + (f"""  if [ "$previous" = {TIMES_FLAG} ]; then times=$a; previous=$a; continue; fi
  if [ "$a" = {TIMES_FLAG} ]; then previous=$a; continue; fi
  [ "$previous" = --frames ] && frames=$a
  [ "$previous" = --fps ] && rate=$a
""" if times else "") + ("""  [ "$previous" = --rate-log ] && log=$a
""" if loan else "")
    after = """if [ -n "$times" ]; then
  awk -v n="$frames" -v r="$rate" 'BEGIN { split(r, f, "/"); d = (2 in f) ? f[2] : 1;
    for (i = 0; i < n; i++) printf "%.6f\\n", i * 1000 * d / f[1] }' > "$times"
fi
""" if times else ""
    after += f"""if [ -n "$log" ]; then
  awk -F, 'NR == 1 {{ print $0 ",{LOAN_COLUMN}"; next }} {{ print $0 ",0" }}' "$log" > "$log.loan"
  mv -- "$log.loan" "$log"
fi
""" if loan else ""
    wrapper.write_text(f"""#!/usr/bin/env bash
# runs {path} (sha256 {digest}): {DISPLAY_RECON} as {OLD_RECON}, a piped --input as a file{adapted}
set -euo pipefail
copy=""
trap '[ -z "$copy" ] || rm -f -- "$copy"' EXIT
args=(); previous=""{' times=""' if times else ""}{' log=""' if loan else ""}
for a in "$@"; do
{loop_extra}  if [ "$previous" = --input ] && [ ! -f "$a" ]; then
    copy=$(mktemp -p {WORK} input-XXXXXX.yuv); cat -- "$a" > "$copy"; previous=$a; a=$copy
  else
    previous=$a
  fi
  [ "$a" = {DISPLAY_RECON} ] && a={OLD_RECON}
  args+=("$a")
done
{path} "${{args[@]}}"
{after}""")
    wrapper.chmod(0o755)
    return wrapper


# --- slice -----------------------------------------------------------------------------

def name_hash(name: str) -> str:
    return hashlib.sha256(name.encode()).hexdigest()


def fresh_clips() -> list[Clip]:
    return chart.chart_clips(str(load_paths().clips / FRESH))


def choose_slice(clips: list[Clip]) -> list[Clip]:
    """SLICE_PER_CLASS clips of each class, the first by a hash of the name."""
    chosen = []
    for content_class, count in SLICE_PER_CLASS.items():
        members = sorted((c for c in clips if c.content_class == content_class),
                         key=lambda c: name_hash(c.name))
        chosen += members[:count]
    return chosen


def slice_cmd(args: argparse.Namespace) -> None:
    clips = choose_slice(fresh_clips())
    OUT.mkdir(parents=True, exist_ok=True)
    record = {"clipset": FRESH, "rule": "per content class, the first clips by SHA-256 of the "
                                        "clip name", "per_class": SLICE_PER_CLASS,
              "clips": [{"name": c.name, "class": c.content_class, "width": c.width,
                         "height": c.height, "fps": c.fps} for c in clips]}
    (OUT / "slice.json").write_text(json.dumps(record, indent=1) + "\n")
    print(f"slice: {len(clips)} clips -> {OUT / 'slice.json'}")


def slice_clips() -> list[Clip]:
    names = [c["name"] for c in json.loads((OUT / "slice.json").read_text())["clips"]]
    by_name = {c.name: c for c in fresh_clips()}
    return [by_name[n] for n in names]


# --- measure ---------------------------------------------------------------------------

def reference_families() -> list[Family]:
    """The zero line first, then the chart's reference encoders (their points on the
    slice are the published chart's, cached)."""
    families = chart.chart_families(Path(sys.executable), chart.PRESETS_DIR,
                                    [ZERO, *(name for name, _ in chart.REFERENCES)])
    return sorted(families, key=lambda f: f.name != ZERO)


def zero_family() -> Family:
    return reference_families()[0]


def codecs_of(tool: Path) -> list[str]:
    """The codecs a build's encoder takes (all six from 2026-11-09; read from its usage)."""
    listed = re.search(r"--codec ([a-z0-9|]+)", encode_usage(tool))
    return [c for c in CODECS if listed and c in listed.group(1).split("|")]


def day_families(builds: Path, day: str) -> list[Family]:
    """The day's Default point of every codec its build has."""
    tool = binary(builds, day_commit(day))
    return [own_family(f"nanocodec-{codec}", tool) for codec in day_codecs(day, tool)]


def day_codecs(day: str, tool: Path) -> list[str]:
    return [c for c in codecs_of(tool) if c in DAY_CODECS.get(day, CODECS)]


def runner(workers: int) -> Runner:
    # J only (no XPSNR): the history reports BD-J
    return Runner(load_paths(), EVALUATION_GATE, workers, over_budget=True)


def published_low_clips(run: Runner, clips: list[Clip]) -> list[Clip]:
    """The slice clips the published chart gave low rungs: the zero line has them."""
    jobs = run.points([zero_family()], clips, DEFAULT_FRAMES, None, ladder=chart.low_ladder)
    covered = {p.clip.name for bench, p in jobs if bench.cached(p)}
    return [c for c in clips if c.name in covered]


def low_clips(builds: Path, run: Runner, clips: list[Clip]) -> list[Clip]:
    """The chart's rule over every day's points, plus the published chart's low clips."""
    curves, families = all_ladders(builds, run, clips)
    needed = {c.name for c in chart.low_rung_clips(curves, families, clips)}
    needed |= {c.name for c in published_low_clips(run, clips)}
    return [c for c in clips if c.name in needed]


def renamed(family: Family, day: str) -> Family:
    return replace(family, name=f"{family.name}#{day}")


def all_ladders(builds: Path, run: Runner, clips: list[Clip],
                ladder=None) -> tuple[dict, list[Family]]:
    """The references' and every day's cached curves (ours under day-qualified names),
    the zero line first."""
    families = reference_families()
    curves = run.measure("history references", families, clips, DEFAULT_FRAMES,
                         budgeted=False, ladder=ladder)
    for day, _ in DAYS:
        own = day_families(builds, day)
        measured = run.measure(f"history {day}", own, clips, DEFAULT_FRAMES, budgeted=False,
                               ladder=ladder)
        for family in own:
            families.append(renamed(family, day))
            for clip in clips:
                curves[(families[-1].name, clip.name)] = measured[(family.name, clip.name)]
    return curves, families


def measure_cmd(args: argparse.Namespace) -> None:
    builds, run, clips = Path(args.builds), runner(args.workers), slice_clips()
    families = [*reference_families(), *day_families(builds, args.day)]
    if args.low:
        clips = low_clips(builds, run, clips)
        jobs = run.points(families, clips, DEFAULT_FRAMES, None, ladder=chart.low_ladder)
    else:
        jobs = run.points(families, clips, DEFAULT_FRAMES, None)
    todo = [j for j in jobs if not j[0].cached(j[1])]
    print(f"history measure {args.day}{' low rungs' if args.low else ''}: {len(clips)} clips, "
          f"{len(families)} families, {len(todo)} of {len(jobs)} points to measure", flush=True)
    run.run_jobs(todo)
    print("refused:", {k: sorted(v) for k, v in run.refused.items()} or "none", flush=True)


# --- speed -----------------------------------------------------------------------------

def plan_path(commit: str) -> Path:
    return WORK / "plans" / f"plan-{commit}.json"


def scan_cmd(args: argparse.Namespace) -> None:
    commit = day_commit(args.day)
    tool = binary(Path(args.builds), commit)
    plan_path(commit).parent.mkdir(parents=True, exist_ok=True)
    points = ",".join(f"nanocodec-{c}" for c in day_codecs(args.day, tool))
    subprocess.run([sys.executable, str(REPO / "tools/dev/anchor_chart_timing.py"), "scan",
                    "--binary", str(tool), "--presets-dir", str(chart.PRESETS_DIR),
                    "--plan", str(plan_path(commit)), "--points", points],
                   check=True, cwd=REPO / "eval", env={**os.environ, "PYTHONPATH": "."})


def callgrind_instructions(argv: list[str]) -> int:
    """Instructions executed by one encode (callgrind's event total)."""
    with tempfile.TemporaryDirectory(dir=WORK) as tmp:
        out = Path(tmp) / "cg.out"
        cmd = ["valgrind", "--tool=callgrind", f"--callgrind-out-file={out}",
               *[str(Path(tmp) / "out.bin") if a == "{OUTPUT}" else a for a in argv]]
        with cpu_slots(1):
            subprocess.run(cmd, check=True, capture_output=True, stdin=subprocess.DEVNULL)
        totals = re.search(r"^(?:summary|totals): (\d+)", out.read_text(), re.M)
        return int(totals.group(1))


def concrete_argv(argv: list[str], tool: Path, clip: str) -> list[str]:
    """A plan command for `tool` on the clip's file; `--temporal-layers 1` left out for a
    build without the flag (one layer was all it coded, as in compat_wrapper)."""
    yuv = main_clips(load_paths())[clip].yuv
    cmd = [str(tool) if i == 0 else str(yuv) if a == "{INPUT}" else a
           for i, a in enumerate(argv)]
    if LAYERS_FLAG in cmd and LAYERS_FLAG not in encode_usage(tool):
        at = cmd.index(LAYERS_FLAG)
        if cmd[at + 1] != "1":
            raise SystemExit(f"{tool} codes one temporal layer only: {cmd}")
        del cmd[at:at + 2]
    return cmd


def counts_path(commit: str) -> Path:
    return WORK / "counts" / f"counts-{commit}.json"


def count_cmd(args: argparse.Namespace) -> None:
    """Callgrind counts of a day's (or the calibration build's) timing commands."""
    calibrating = args.day == "calibration"
    commit = CALIBRATION if calibrating else day_commit(args.day)
    # the binary itself, never compat_wrapper's script: callgrind counts the process it starts
    tool = Path(args.builds) / commit / "nanocodec"
    plan = json.loads((TIMING_PLAN if calibrating else plan_path(commit)).read_text())["points"]
    wanted = [(f"nanocodec-{c}", clip) for c in day_codecs(args.day, tool)
              for clip in plan.get(f"nanocodec-{c}", {})]
    path = counts_path(commit)
    path.parent.mkdir(parents=True, exist_ok=True)
    counts = json.loads(path.read_text()) if path.is_file() else {}
    todo = [(f, c) for f, c in wanted if c not in counts.get(f, {})]

    def run(item: tuple[str, str]) -> tuple[str, str, int]:
        family, clip = item
        entry = plan[family][clip]
        return family, clip, callgrind_instructions(concrete_argv(entry["argv"], tool, clip))

    with ThreadPoolExecutor(args.workers) as pool:
        for family, clip, instructions in pool.map(run, todo):
            counts.setdefault(family, {})[clip] = {"instructions": instructions,
                                                  "qp": plan[family][clip]["qp"]}
            path.write_text(json.dumps(counts, indent=1) + "\n")
            print(f"{commit} {family:18s} {clip:20s} {instructions / 1e9:8.2f} G", flush=True)


def estimated_fps(counts: dict, calibration: dict, published: dict, family: str) -> float | None:
    """1000 / geomean over the timing clips of (published ms x instructions / calibration
    instructions): the chart's fps, with the calibration build's c8a time per instruction."""
    ms = published.get(family, {}).get("ms_per_frame", {})
    clips = [c for c in ms if c in counts.get(family, {}) and c in calibration.get(family, {})]
    if not clips:
        return None
    scaled = [ms[c] * counts[family][c]["instructions"] / calibration[family][c]["instructions"]
              for c in clips]
    return 1000.0 / chart.geomean(scaled)


# --- report ----------------------------------------------------------------------------

# --- activity --------------------------------------------------------------------------

def git(*args: str) -> str:
    return subprocess.run(["git", "-C", str(REPO), *args], check=True, capture_output=True,
                          text=True).stdout


def path_area(path: str) -> str:
    """ACTIVITY_AREAS: Markdown anywhere is docs; then by top-level directory."""
    if path.endswith(".md"):
        return "docs"
    top = path.split("/", 1)[0]
    return {"crates": "rust", "eval": "eval_tools", "tools": "eval_tools",
            "docs": "docs"}.get(top, "other")


def commit_agent(trailers: str) -> str:
    """The agent family a commit's trailers name (AGENT_TRAILERS), else `unmarked`."""
    for agent, pattern in AGENT_TRAILERS:
        if re.search(pattern, trailers, re.I):
            return agent
    return "unmarked"


def rust_lines(commit: str) -> int:
    """Lines of the .rs files under crates/ at `commit`."""
    blobs = [line.split()[2] for line in git("ls-tree", "-r", commit, "--", "crates").splitlines()
             if line.endswith(".rs")]
    batch = subprocess.run(["git", "-C", str(REPO), "cat-file", "--batch"], input="\n".join(blobs).encode(),
                           capture_output=True, check=True).stdout
    # each object comes as a header line, its content, then a newline of its own
    return batch.count(b"\n") - 2 * len(blobs)


def activity(day: str, commit: str, since: str) -> dict:
    """The integration branch's first-parent commits from `since` to the end of `day` (UTC)
    up to `commit`: their count, lines added / removed per area, commits per agent by
    trailer; Rust lines at `commit`."""
    log = git("log", f"{commit}", "--first-parent", "--diff-merges=first-parent", "--numstat",
              f"--since={since} 00:00:00 +0000", f"--until={day} 23:59:59 +0000",
              f"--format={COMMIT_MARK}%(trailers:only,unfold)")
    lines = {area: [0, 0] for area in ("rust", "eval_tools", "docs", "other")}
    agents: dict[str, int] = {}
    commits = 0
    for chunk in log.split(COMMIT_MARK)[1:]:
        commits += 1
        trailers, *rows = chunk.split("\n")
        stats = [r.split("\t") for r in rows if r.count("\t") == 2]
        trailer_text = "\n".join([trailers, *(r for r in rows if r.count("\t") != 2)])
        agent = commit_agent(trailer_text)
        agents[agent] = agents.get(agent, 0) + 1
        for added, removed, path in stats:
            if added != "-":  # binary files
                lines[path_area(path)][0] += int(added)
                lines[path_area(path)][1] += int(removed)
    return {"since": since, "commits": commits, "lines": lines, "agents": agents,
            "rust_lines_total": rust_lines(commit)}


def quality_points(builds: Path, run: Runner, clips: list[Clip]):
    """Every reference and every day's point vs the zero line on one shared clip set
    (nceval.chart.anchor_points), with the low rungs where the chart's rule puts them."""
    curves, families = all_ladders(builds, run, clips)
    low = low_clips(builds, run, clips)
    if low:
        extra, _ = all_ladders(builds, run, low, ladder=chart.low_ladder)
        for key, points in extra.items():
            curves[key] = curves[key] + points
    points, excluded = chart.anchor_points(curves, families, clips, run,
                                           {f.name: f.name for f in families})
    return points, excluded, low


def bd_values(point) -> dict:
    return {"j": rounded(point.bd_j),
            "iqr": [rounded(v) for v in point.iqr] if point.iqr else None,
            "clips_scored": point.scored, "chained": len(point.chained),
            "flagged": point.flagged}


def report_cmd(args: argparse.Namespace) -> None:
    clips = slice_clips()
    points, excluded, low = quality_points(Path(args.builds), runner(args.workers), clips)
    site = json.loads(SITE_CHART.read_text())
    view = next(v for v in site["views"] if v["id"] == VIEW)
    published = json.loads(TIMING_X86.read_text())["points"]
    calibration = json.loads(counts_path(CALIBRATION).read_text())
    # each day's main landings, from its commit messages (CAPTIONS: written by hand from git log)
    captions = json.loads(CAPTIONS.read_text()) if CAPTIONS.is_file() else {}
    references = {p.family: {**bd_values(p), "label": site["points"][p.family]["label"],
                             "owner": site["points"][p.family]["owner"],
                             "fps_x86": view["values"][p.family]["fps"]["x86"]}
                  for p in points if "#" not in p.family}
    days = []
    for day, commit in DAYS:
        counts = json.loads(counts_path(commit).read_text()) if counts_path(commit).is_file() \
            else {}
        values = {}
        for p in points:
            family, _, at = p.family.partition("#")
            if at == day:
                values[family.removeprefix("nanocodec-")] = {
                    **bd_values(p),
                    "fps_x86_estimated": rounded(estimated_fps(counts, calibration, published,
                                                               family)),
                    "instructions_per_frame": {c: round(e["instructions"] / TIMING_FRAMES)
                                               for c, e in counts.get(family, {}).items()},
                    "timing_qp": {c: e["qp"] for c, e in counts.get(family, {}).items()}}
        days.append({"date": day, "commit": commit, "values": values,
                     "caption": captions.get(day, []), "activity": activity(day, commit, FIRST_COMMIT_DAY if day == DAYS[0][0] else day)})
    record = {
        "view": VIEW, "zero": ZERO, "zero_label": ZERO_LABEL, "fresh_clips": view["clips"],
        "ladder_kbps": site["ladder_kbps"], "low_ladder_kbps": site["low_ladder_kbps"],
        "frames": site["frames"], "timing_rung_kbps": site["timing_rung_kbps"],
        "slice": json.loads((OUT / "slice.json").read_text()),
        "clips_used": len(clips) - len(excluded),
        "excluded": [{"clip": e.clip, "class": e.content_class, "unscored": list(e.unscored)}
                     for e in excluded],
        "low_rung_clips": [c.name for c in low],
        "calibration": {"commit": CALIBRATION, "release": CALIBRATION_RELEASE,
                        "instructions_per_frame": {
                            f.removeprefix("nanocodec-"): {c: round(e["instructions"] /
                                                                    TIMING_FRAMES)
                                                           for c, e in clips_.items()}
                            for f, clips_ in calibration.items()},
                        "timing": str(TIMING_X86.relative_to(REPO)),
                        "plan": str(TIMING_PLAN.relative_to(REPO))},
        "references": references,
        "days": days,
    }
    text = json.dumps(record, indent=1) + "\n"
    for path in (OUT / "history.json", PAGE_DATA):
        path.write_text(text)
    (OUT / "README.md").write_text(markdown(record))
    print(f"history: {len(days)} days -> {OUT / 'history.json'}, {PAGE_DATA}")


def markdown(record: dict) -> str:
    """The docs page: what was measured, then one row per day (J, estimated fps, captions)."""
    present = [c for c in CODECS if any(c in d["values"] for d in record["days"])]
    slice_ = record["slice"]
    lines = [
        "# History of the headline chart, 2026-11-07 to 2026-11-20",
        "",
        "Generated by `tools/dev/history_chart.py report` (do not edit by hand); the animation is "
        "[web/results/history.html](../../../web/results/history.html), also as "
        "[history.gif](history.gif) and [history.mp4](history.mp4), one PNG per day beside them.",
        "",
        "What was measured:",
        "",
        "- **Builds:** the last commit of each UTC day on the integration branch, built now as a "
        "plain release build; 2026-11-06's build has no CBR rate control (`--qp` only), so the "
        "history starts on 2026-11-07, where H.264 alone is shown (that build's HEVC and AV1 "
        "refuse frame sizes that are not multiples of 8, most of the slice).",
        "- **Points:** each codec's Default (no `--preset`), real-time CBR on the chart's ladder "
        f"({'/'.join(map(str, record['ladder_kbps']))} kbps at 720p30 scaled per clip, plus "
        f"{'/'.join(map(str, record['low_ladder_kbps']))} kbps on the {len(record['low_rung_clips'])} "
        f"clips whose curves need them), {record['frames']} frames, one key frame, our "
        "reconstruction scored (nceval.chart's engine).",
        f"- **Quality:** BD-J (PSNR-YUV, VMAF v1, MS-SSIM in equal thirds, class-balanced) against "
        f"{record['zero_label']}, on a fixed slice of {len(slice_['clips'])} of the "
        f"{record['fresh_clips']} held-out fresh clips ({slice_['rule']}: "
        + ", ".join(f"{n} {k}" for k, n in slice_["per_class"].items())
        + f"), averaged over the {record['clips_used']} clips on which every point of every day "
        "and every reference overlaps the zero line"
        + (f" (left out: {', '.join(e['clip'] for e in record['excluded'])})"
           if record["excluded"] else "") + ".",
        "- **Speed:** fps estimated from instructions, scaled to the c8a: callgrind instruction "
        "counts of the chart's timing commands (three 720p clips, 150 frames, fixed QP found per "
        f"build for about {record['timing_rung_kbps']} kbps), times release "
        f"{record['calibration']['release']}'s measured c8a time per instruction for the same "
        f"codec and clip (build {record['calibration']['commit']}; its timed build was PGO, every "
        "day here is a plain release build); 1000 / geometric mean over the clips. No old build "
        "was timed.",
        "- **References:** the overview chart's encoders at today's versions, their quality "
        "re-averaged on the same clips, their fps as timed on the c8a.",
        "- **Activity:** from git on the integration branch (first parent): commits that day "
        f"(the first row counts from the first commit, {FIRST_COMMIT_DAY}), lines added and "
        "removed by area (history.json `activity`), commits per agent where a trailer names it "
        "(Co-Authored-By / Claude-Session, Codex; none name Gemini in this period, others carry "
        "no agent trailer), and the lines of the `.rs` files under crates/ at the day's build. "
        "The code is written and maintained by AI coding agents under the direction of one person.",
        "- **Captions:** each day's landings with the largest effect their own commit messages "
        "state, by codec (the numbers are those commits' own measurements on their own clip "
        "sets, not this chart's).",
        "",
        "| Day | Build | " + " | ".join(f"{c} J" for c in present) + " | "
        + " | ".join(f"{c} fps" for c in present)
        + " | Commits | Rust lines | Main changes that day |",
        "|---|---|" + "---:|" * (2 * len(present) + 2) + "---|",
    ]
    for day in record["days"]:
        values = day["values"]
        j = [f"{values[c]['j']:+.1f} %" if c in values and values[c]["j"] is not None else "–"
             for c in present]
        speed = [f"{values[c]['fps_x86_estimated']:.0f}" if c in values
                 and values[c]["fps_x86_estimated"] else "–" for c in present]
        work = day["activity"]
        lines.append(f"| {day['date']} | `{day['commit']}` | " + " | ".join(j + speed)
                     + f" | {work['commits']:,} | {work['rust_lines_total']:,} | "
                     + "<br>".join(day["caption"]) + " |")
    lines += ["", "References (fixed in every frame):", "",
              "| Encoder | J | fps (c8a) |", "|---|---:|---:|"]
    lines += [f"| {r['label']} | {r['j']:+.1f} % | {r['fps_x86']:.0f} |"
              for r in record["references"].values() if r["j"] is not None]
    return "\n".join(lines) + "\n"


# --- frames ----------------------------------------------------------------------------

class QuietHandler(http.server.SimpleHTTPRequestHandler):
    def log_message(self, *args) -> None:
        pass


def frames_cmd(args: argparse.Namespace) -> None:
    """Screenshots of history.html?frame=N&still=1 (the page's own drawing, so the frames
    are the page's style), then the GIF and MP4 (ffmpeg) into OUT."""
    from playwright.sync_api import sync_playwright

    handler = functools.partial(QuietHandler, directory=str(REPO / "web"))
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    base = f"http://127.0.0.1:{server.server_address[1]}/results/history.html"
    days = json.loads(PAGE_DATA.read_text())["days"]
    frames = WORK / "frames"
    frames.mkdir(parents=True, exist_ok=True)
    with sync_playwright() as pw:
        browser = pw.chromium.launch()
        page = browser.new_page(viewport={"width": FRAME_WIDTH, "height": 900},
                                device_scale_factor=1, color_scheme="light")
        for index in range(len(days)):
            page.goto(f"{base}?frame={index}&still=1")
            page.wait_for_selector("body[data-ready=true]")
            page.locator(".chart-card").screenshot(path=str(frames / f"frame-{index:02d}.png"))
        browser.close()
    server.shutdown()
    pattern = str(frames / "frame-%02d.png")
    # each day FRAME_SECONDS, the last held longer
    timing = ["-framerate", f"1/{FRAME_SECONDS}", "-i", pattern]
    palette = (f"[0:v]tpad=stop_mode=clone:stop_duration={LAST_FRAME_HOLD},split[a][b];"
               "[a]palettegen=max_colors=64[p];[b][p]paletteuse=dither=none")
    subprocess.run(["ffmpeg", "-y", "-loglevel", "error", *timing, "-filter_complex", palette,
                    "-r", "1", str(OUT / "history.gif")], check=True)
    subprocess.run(["ffmpeg", "-y", "-loglevel", "error", *timing, "-vf",
                    f"tpad=stop_mode=clone:stop_duration={LAST_FRAME_HOLD},"
                    "pad=ceil(iw/2)*2:ceil(ih/2)*2,format=yuv420p", "-r", "10",
                    "-c:v", "libx264", "-crf", "28", "-movflags", "+faststart",
                    str(OUT / "history.mp4")], check=True)
    for index in range(len(days)):
        shutil.copyfile(frames / f"frame-{index:02d}.png",
                        OUT / f"frame-{index:02d}-{days[index]['date']}.png")
    print(f"frames: {len(days)} -> {OUT}")


def rounded(value: float | None, places: int = 2) -> float | None:
    return None if value is None or math.isnan(value) else round(value, places)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    sub = parser.add_subparsers(dest="command", required=True)
    sub.add_parser("slice")
    sub.add_parser("frames")
    for name in ("measure", "scan", "count", "report"):
        p = sub.add_parser(name)
        p.add_argument("--builds", required=True, help="DIR/<commit>/nanocodec")
        p.add_argument("--workers", type=int, default=8)
        if name != "report":
            p.add_argument("--day", required=True,
                           help="a DAYS date (count: or 'calibration')")
        if name == "measure":
            p.add_argument("--low", action="store_true", help="the low rungs (after all ladders)")
    args = parser.parse_args()
    {"slice": slice_cmd, "frames": frames_cmd, "measure": measure_cmd, "scan": scan_cmd, "count": count_cmd,
     "report": report_cmd}[args.command](args)


if __name__ == "__main__":
    main()
