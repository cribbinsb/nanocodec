#!/usr/bin/env python3
"""Refresh the bitrate-vs-speed charts for the families one commit changes.

    python3 tools/dev/chart_refresh.py COMMIT --families nanocodec-h264,nanocodec-h264@h264-fast \\
        [--from STEP] [--workers 4] [--cpus 9,11,13] [--dry-run]

Run it from your own worktree: it writes that tree's docs/results (the
charts, their plan, timing and build record), which you then commit and land.
Every chart family is measured on its own build, recorded in
docs/results/bd-vs-speed-builds.json (family -> build id; build id ->
description); a build lives in BUILDS_ROOT/<id>/ on the PC (`nanocodec` and
the commit's `presets/`) and on the Jetson (`nanocodec`). The steps, in order
(`--from` resumes at one):

  build        COMMIT built for x86 in the tool's own worktree and target dir
               (chart-build) and for the Jetson from the same tree (git archive
               over ssh, under jetson-build.sh), in parallel. A family whose
               sources (crates/, Cargo.*, presets/) did not change since its
               recorded build keeps that build: its cached points stay valid.
  delete       the replaced build's cached chart points of each refreshed family
               (VAL ladder and low rungs, by exact identity: cbr.Bench.result_path),
               so each curve keeps one result version.
  scan         the timing plan's quantizers of the refreshed families
               (anchor_chart_timing.py scan) in docs/results/bd-vs-speed-plan.json.
  measure      nceval.chart measure of the refreshed families, in parts that fit the
               30-minute budget; the last part adds the low rungs.
  time-x86     anchor_chart_timing.py time-host on pinned CPUs, merged into
               bd-vs-speed-timing-x86.json on the stored session's footing: each
               per-clip time is scaled by the stored x264-medium time over the one
               paired with it (the shared PC's speed drifts between sessions; the
               raw times are kept in raw_ms_per_frame).
  time-jetson  the same streams timed on the Jetson (anchor_chart_timing.py time
               under jetson-timed.sh, which retries until the board is quiet),
               merged into bd-vs-speed-timing.json.
  render       nceval.chart render of both charts, every family on its build.

This replaces the per-refresh scripts of the chart5 work (h264q.sh, run.py,
check_landed.sh, del_av1.py).
"""

from __future__ import annotations

import argparse
import json
import math
import os
import shlex
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
DATA = Path(os.environ.get("NC_DATA_ROOT", Path.home() / "nanocodec-data"))
#: Chart builds on both machines (the Jetson's home has the same layout).
BUILDS_ROOT = "nanocodec-data/charts/builds"
BUILD_TREE = DATA / "worktrees" / "chart-build"
BUILD_TARGET = DATA / "targets" / "chart-build"
WORK = DATA / "work" / "chart-refresh"
JETSON = "mark@192.168.1.35"
JETSON_WORK = "nanocodec-data/work/chart-refresh"
JETSON_TARGET = "nanocodec-data/targets/chart-build"
JETSON_BUILD_JOBS = 6
RESULTS = "docs/results"
BUILDS_FILE = f"{RESULTS}/bd-vs-speed-builds.json"
PLAN_FILE = f"{RESULTS}/bd-vs-speed-plan.json"
TIMING_FILE = f"{RESULTS}/bd-vs-speed-timing.json"
TIMING_X86_FILE = f"{RESULTS}/bd-vs-speed-timing-x86.json"
#: The paths whose change can change an encoder build's output.
BUILD_INPUTS = ("crates", "Cargo.toml", "Cargo.lock", "presets", "rust-toolchain.toml",
                ".cargo")
STEPS = ("build", "delete", "scan", "measure", "time-x86", "time-jetson", "render")
MEMORY_SCOPE = ["systemd-run", "--user", "--scope", "-q", "-p", "MemoryMax=8G",
                "-p", "MemorySwapMax=0"]
ANCHOR = "x264-medium"
#: Times a quiet-board timing slot is retried before giving up (jetson-timed.sh
#: refuses after 5 minutes of load).
JETSON_ATTEMPTS = 6


class Refresh:
    def __init__(self, args: argparse.Namespace):
        self.args = args
        self.commit = git("rev-parse", "--short=8", f"{args.commit}^{{commit}}")
        self.families = args.families.split(",")
        self.record = json.loads((REPO / BUILDS_FILE).read_text())
        unknown = [f for f in self.families if f not in self.record["families"]]
        if unknown:
            raise SystemExit(f"not chart families: {', '.join(unknown)}")
        recorded = self.record["families"]
        #: Families still on an older build whose sources differ: built and
        #: their old points deleted. One whose sources did not change keeps its
        #: build and cached points (a later step never touches it).
        self.stale = [f for f in self.families
                      if recorded[f] != self.commit and not sources_equal(recorded[f], self.commit)]
        for family in sorted(set(self.families) - set(self.stale)):
            if recorded[family] != self.commit:
                print(f"{family}: sources unchanged since {recorded[family]}: keeps that build")
        #: Families measured and timed on this commit's build.
        self.targets = [f for f in self.families if f in self.stale or recorded[f] == self.commit]
        WORK.mkdir(parents=True, exist_ok=True)

    # --- helpers ---------------------------------------------------------------------

    def run(self, cmd: list[str], log: str, cwd: Path = REPO, scope: bool = False,
            env: dict[str, str] | None = None) -> None:
        cmd = (MEMORY_SCOPE + cmd) if scope else cmd
        print(f"  $ {shlex.join(cmd)}  [{WORK / 'logs' / log}]", flush=True)
        if self.args.dry_run:
            return
        (WORK / "logs").mkdir(exist_ok=True)
        with (WORK / "logs" / log).open("a") as out:
            status = subprocess.run(cmd, cwd=cwd, stdout=out, stderr=subprocess.STDOUT,
                                    stdin=subprocess.DEVNULL,
                                    env={**os.environ, **(env or {})}).returncode
        if status:
            raise SystemExit(f"failed ({status}); see {WORK / 'logs' / log}")

    def build_dir(self, build: str) -> Path:
        return Path.home() / BUILDS_ROOT / build

    def builds(self) -> tuple[dict[str, Path], dict[str, Path]]:
        """Every family's (binary, presets directory), as recorded."""
        dirs = {f: self.build_dir(b) for f, b in self.record["families"].items()}
        return ({f: d / "nanocodec" for f, d in dirs.items()},
                {f: d / "presets" for f, d in dirs.items()})

    def chart_args(self) -> list[str]:
        """nceval.chart's build arguments: every family on its recorded build."""
        base = self.build_dir(self.record["base"])
        args = ["--binary", str(base / "nanocodec"), "--presets-dir", str(base / "presets")]
        binaries, presets = self.builds()
        for family in sorted(binaries):
            args += ["--binary-for", f"{family}={binaries[family]}",
                     "--presets-for", f"{family}={presets[family]}"]
        return args

    def save_record(self) -> None:
        if not self.args.dry_run:
            (REPO / BUILDS_FILE).write_text(json.dumps(self.record, indent=1) + "\n")

    # --- steps -----------------------------------------------------------------------

    def build(self) -> None:
        """Build COMMIT on both machines (unless no stale family needs it)."""
        if not self.stale:
            return
        target = self.build_dir(self.commit)
        jetson = self.start_jetson_build()
        if not BUILD_TREE.exists():
            self.run(["git", "worktree", "add", "--detach", str(BUILD_TREE), self.commit],
                     "build.log")
        self.run(["git", "checkout", "-q", "--detach", self.commit], "build.log", BUILD_TREE)
        self.run(["cargo", "build", "--release", "-j8", "-p", "nc-cli"], "build.log",
                 BUILD_TREE, env={"CARGO_TARGET_DIR": str(BUILD_TARGET),
                                  "PATH": f"{Path.home() / '.cargo/bin'}:{os.environ['PATH']}"})
        if not self.args.dry_run:
            target.mkdir(parents=True, exist_ok=True)
            shutil.copy2(BUILD_TARGET / "release" / "nanocodec", target / "nanocodec")
            shutil.rmtree(target / "presets", ignore_errors=True)
            shutil.copytree(BUILD_TREE / "presets", target / "presets")
        if jetson is not None and jetson.wait():
            raise SystemExit(f"Jetson build failed; see {WORK / 'logs' / 'jetson-build.log'}")
        self.verify_jetson_build()
        self.record["builds"].setdefault(self.commit, self.commit)
        self.save_record()  # builds exist on both machines; families move after delete

    def start_jetson_build(self) -> subprocess.Popen | None:
        """git archive of COMMIT into a fresh Jetson source dir, built under the shared lock."""
        src = f"{JETSON_WORK}/src-{self.commit}"
        build = f"{BUILDS_ROOT}/{self.commit}"
        remote = (f"rm -rf {src} && mkdir -p {src} && cd {src} && tar -x -m && "
                  f"echo {self.commit} > COMMIT && ~/nanocodec-data/jetson-build.sh nice -n 19 "
                  f"env PATH=$HOME/.cargo/bin:$PATH cargo build --release "
                  f"-j{JETSON_BUILD_JOBS} -p nc-cli --target-dir ~/{JETSON_TARGET} && "
                  f"mkdir -p ~/{build} && cp ~/{JETSON_TARGET}/release/nanocodec ~/{build}/ && "
                  f"cp COMMIT ~/{build}/ && cd && rm -rf {src}")
        command = (f"git -C {shlex.quote(str(REPO))} archive {self.commit} | "
                   f"ssh -o BatchMode=yes {JETSON} {shlex.quote(remote)}")
        print(f"  $ {command}", flush=True)
        if self.args.dry_run:
            return None
        (WORK / "logs").mkdir(exist_ok=True)
        log = (WORK / "logs" / "jetson-build.log").open("a")
        return subprocess.Popen(["bash", "-c", command], stdout=log, stderr=subprocess.STDOUT,
                                stdin=subprocess.DEVNULL)

    def verify_jetson_build(self) -> None:
        if self.args.dry_run:
            return
        built = ssh(f"cat ~/{BUILDS_ROOT}/{self.commit}/COMMIT").strip()
        if built != self.commit:
            raise SystemExit(f"the Jetson build names {built!r}, not {self.commit}")

    def delete(self) -> None:
        """Delete the replaced builds' cached chart points; record the new build."""
        sys.path.insert(0, str(REPO / "eval"))
        from nceval.chart import chart_clips, low_ladder
        from nceval.config import load_paths
        from nceval.gatepolicy import EVALUATION_GATE
        from nceval.realuse import DEFAULT_FRAMES, Runner, own_family

        runner = Runner(load_paths(), EVALUATION_GATE, 1, over_budget=True)
        clips = chart_clips(None)
        for family in self.stale:
            old = self.build_dir(self.record["families"][family])
            if not (old / "nanocodec").is_file():
                print(f"  {family}: old build {old} is gone; nothing to delete")
            else:
                stale = [own_family(family, old / "nanocodec", old / "presets")]
                jobs = (runner.points(stale, clips, DEFAULT_FRAMES, None)
                        + runner.points(stale, clips, DEFAULT_FRAMES, None, ladder=low_ladder))
                removed = 0
                for bench, point in jobs:
                    path = bench.result_path(point)
                    for entry in (path, path.with_name(path.name + ".lock")):
                        if entry.exists():
                            removed += 1
                            if not self.args.dry_run:
                                entry.unlink()
                print(f"  {family}: {'would delete' if self.args.dry_run else 'deleted'} "
                      f"{removed} cached files of {len(jobs)} old points")
            self.record["families"][family] = self.commit
        self.drop_unused_builds()
        self.save_record()

    def drop_unused_builds(self) -> None:
        used = set(self.record["families"].values()) | {self.record["base"]}
        for build in sorted(set(self.record["builds"]) - used):
            print(f"  build {build} is no longer used: removed on both machines")
            del self.record["builds"][build]
            if not self.args.dry_run:
                shutil.rmtree(self.build_dir(build), ignore_errors=True)
                ssh(f"rm -rf ~/{BUILDS_ROOT}/{build}")

    def scan(self) -> None:
        build = self.build_dir(self.commit)
        self.run(["python3", "../tools/dev/anchor_chart_timing.py", "scan",
                  "--binary", str(build / "nanocodec"), "--presets-dir", str(build / "presets"),
                  "--plan", str(REPO / PLAN_FILE), "--points", ",".join(self.targets)],
                 "scan.log", REPO / "eval", scope=True, env={"PYTHONPATH": "."})

    def measure(self) -> None:
        parts = 1 if self.args.dry_run else self.measure_parts()  # needs the build
        for index in range(1, parts + 1):
            part = ["--part", f"{index}/{parts}"] if parts > 1 else []
            # The parts are already sized to the budget (measure_parts); measure's own
            # 30-minute check prices at the slots free at that instant, so it would refuse a
            # part whenever the machine got busier after sizing. It guards hand-run jobs.
            self.run(["python3", "-m", "nceval.chart", "measure", *self.chart_args(),
                      "--points", ",".join(self.targets), "--workers", str(self.args.workers),
                      "--over-budget", *part], "measure.log", REPO / "eval", scope=True)

    def measure_parts(self) -> int:
        """How many class-balanced clip parts keep each measure under the budget.

        Priced at this process's slot share (what one measure process may hold), not at
        the slots free at this instant, so the part count does not swing with the
        machine's momentary load."""
        sys.path.insert(0, str(REPO / "eval"))
        from nceval.budget import MAX_MINUTES, estimate_minutes
        from nceval.slots import owner_share
        from nceval.chart import chart_clips, chart_families
        from nceval.config import load_paths
        from nceval.gatepolicy import EVALUATION_GATE
        from nceval.realuse import DEFAULT_FRAMES, Runner
        from nceval.stages import PART_FILL

        binaries, presets = self.builds()
        base = self.build_dir(self.record["base"])
        families = chart_families(base / "nanocodec", base / "presets", self.targets,
                                  binaries, presets)
        runner = Runner(load_paths(), EVALUATION_GATE, self.args.workers, over_budget=True)
        minutes = estimate_minutes(runner.price(runner.points(families, chart_clips(None),
                                                              DEFAULT_FRAMES, None)),
                                   slots=owner_share())
        return max(1, math.ceil(minutes / (MAX_MINUTES * PART_FILL)))

    def time_x86(self) -> None:
        build = self.build_dir(self.commit)
        out = WORK / f"host-{self.commit}"
        if out.exists() and not self.args.dry_run:
            shutil.rmtree(out)  # a re-run times afresh
        self.run(["python3", "../tools/dev/anchor_chart_timing.py", "time-host",
                  "--plan", str(REPO / PLAN_FILE), "--binary", str(build / "nanocodec"),
                  "--presets-dir", str(build / "presets"), "--points", ",".join(self.targets),
                  "--cpus", self.args.cpus, "--out-dir", str(out)],
                 "time-x86.log", REPO / "eval", scope=True, env={"PYTHONPATH": "."})
        if not self.args.dry_run:
            merge_timing(REPO / TIMING_X86_FILE, sorted(out.glob("t-*.json")), rescale=True)
            shutil.rmtree(out)

    def time_jetson(self) -> None:
        local = WORK / f"jetson-{self.commit}"
        binary = f"~/{BUILDS_ROOT}/{self.commit}/nanocodec"
        if not self.args.dry_run:
            ssh(f"rm -rf {JETSON_WORK}/timing && mkdir -p {JETSON_WORK}/timing")
            scp([str(REPO / PLAN_FILE), str(REPO / "tools/dev/anchor_chart_timing.py")],
                f"{JETSON}:{JETSON_WORK}/timing/")
        first = None
        for family in self.targets:
            anchor = ["--anchor-from", f"t-{first}.json"] if first else []
            command = (f"cd {JETSON_WORK}/timing && for attempt in $(seq {JETSON_ATTEMPTS}); "
                       f"do ~/nanocodec-data/jetson-timed.sh python3 anchor_chart_timing.py time "
                       f"--plan bd-vs-speed-plan.json --point {shlex.quote(family)} "
                       f"--nanocodec {binary} --out t-{shlex.quote(family)}.json "
                       f"{shlex.join(anchor)} && exit 0; sleep 60; done; exit 1")
            self.run(["ssh", "-o", "BatchMode=yes", JETSON, command], "time-jetson.log")
            first = first or family
        if not self.args.dry_run:
            local.mkdir(parents=True, exist_ok=True)
            scp([f"{JETSON}:{JETSON_WORK}/timing/t-{f}.json" for f in self.targets], str(local))
            merge_timing(REPO / TIMING_FILE, sorted(local.glob("t-*.json")), rescale=False)
            shutil.rmtree(local)
            ssh(f"rm -rf {JETSON_WORK}/timing")

    def render(self) -> None:
        meta = WORK / "meta.json"
        if not self.args.dry_run:
            meta.write_text(json.dumps(self.meta(), indent=1) + "\n")
        self.run(["python3", "-m", "nceval.chart", "render", *self.chart_args(),
                  "--timing", str(REPO / TIMING_FILE), "--timing-x86", str(REPO / TIMING_X86_FILE),
                  "--meta", str(meta), "--out", str(REPO / RESULTS),
                  "--workers", str(self.args.workers)], "render.log", REPO / "eval", scope=True)

    def meta(self) -> dict:
        """The methodology note's build facts, from the build record: the base
        build, and the families on other builds by chart label."""
        sys.path.insert(0, str(REPO / "eval"))
        from nceval.chart import OURS

        labels = dict(OURS)
        base = self.record["base"]
        others: dict[str, list[str]] = {}
        for family, build in self.record["families"].items():
            if build != base:
                others.setdefault(build, []).append(labels[family])
        describe = self.record["builds"]
        line = describe[base] + (" (" + "; ".join(
            f"{', '.join(names)}: {describe[build]}" for build, names in sorted(others.items()))
            + ")" if others else "")
        return {**self.record["tools"], "commit": line, "build": line,
                "x86_timing_note": self.record.get("x86_timing_note", "")}


def git(*args: str) -> str:
    return subprocess.run(["git", "-C", str(REPO), *args], check=True, capture_output=True,
                          text=True).stdout.strip()


def sources_equal(old: str, new: str) -> bool:
    """Whether two commits build the same encoder (no change under BUILD_INPUTS);
    False when `old` is not a commit (a hand-made build)."""
    try:
        git("rev-parse", "--verify", f"{old}^{{commit}}")
    except subprocess.CalledProcessError:
        return False
    return subprocess.run(["git", "-C", str(REPO), "diff", "--quiet", old, new, "--",
                           *BUILD_INPUTS]).returncode == 0


def ssh(command: str) -> str:
    return subprocess.run(["ssh", "-o", "BatchMode=yes", JETSON, command], check=True,
                          capture_output=True, text=True, stdin=subprocess.DEVNULL).stdout


def scp(sources: list[str], destination: str) -> None:
    subprocess.run(["scp", "-q", *sources, destination], check=True, stdin=subprocess.DEVNULL)


def merge_timing(stored_path: Path, records: list[Path], rescale: bool) -> None:
    """Replace the timed points' entries in a stored timing file.

    `rescale` puts each per-clip time on the stored session's footing: times
    the stored anchor time over the anchor time paired with it.
    """
    stored = json.loads(stored_path.read_text())
    reference = stored["points"][ANCHOR]["ms_per_frame"]
    for path in records:
        record = json.loads(path.read_text())
        clips = record["clips"]
        raw = {c: v["ms_per_frame"]["point"] for c, v in clips.items()}
        paired = {c: v["ms_per_frame"]["anchor"] for c, v in clips.items()}
        entry = {"budget_fraction": {c: v["budget_fraction"] for c, v in clips.items()}}
        if rescale:
            entry.update(ms_per_frame={c: raw[c] * reference[c] / paired[c] for c in raw},
                         anchor_ms_per_frame=dict(reference), raw_ms_per_frame=raw)
        else:
            entry.update(ms_per_frame=raw, anchor_ms_per_frame=paired)
        stored["points"][record["point"]] = entry
        print(f"  {stored_path.name}: {record['point']} re-timed")
    stored_path.write_text(json.dumps(stored, indent=1) + "\n")


def main() -> None:
    p = argparse.ArgumentParser(description=__doc__,
                                formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("commit", help="the commit to build (e.g. the landed change)")
    p.add_argument("--families", required=True,
                   help="comma-separated chart families it changes, e.g. nanocodec-h264")
    p.add_argument("--from", dest="start", choices=STEPS, default=STEPS[0],
                   help="resume at this step")
    p.add_argument("--workers", type=int, default=4, help="measure workers (at most 8)")
    p.add_argument("--cpus", default="9,11,13",
                   help="logical CPUs for x86 timing, one per physical core")
    p.add_argument("--dry-run", action="store_true", help="print the steps' commands only")
    args = p.parse_args()
    refresh = Refresh(args)
    for step in STEPS[STEPS.index(args.start):]:
        print(f"== {step}", flush=True)
        getattr(refresh, step.replace("-", "_"))()
    print(f"done: commit {RESULTS} and {BUILDS_FILE}", flush=True)


if __name__ == "__main__":
    main()
