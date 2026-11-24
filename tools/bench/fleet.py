#!/usr/bin/env python3
"""Stage a BP-3 run, run its encode and score stages on rented boxes, collect the records.

    python3 tools/bench/fleet.py stage RUN --jobs JOBS.json --bin DIR --cfg DIR --clips DIR \
        [--canaries N]
    python3 tools/bench/fleet.py run RUN --series c8i [--type c8i.2xlarge --region eu-north-1] \
        [--boxes K] [--score-here] [--budget USD]

The driver of section 13 (docs/benchmark-procedure.md). `stage` freezes a run directory:

  - `jobs.json` (from `plan.py`), `manifest.json` (every binary's SHA-256, the record's phase,
    the procedure commit), and the canary count (each box draws that many of its own jobs,
    seeded by its index, as its canaries);
  - `stage/`: `bin/`, `cfg/`, the clips as `<name>.yuv.zst` (each holds exactly the jobs'
    frames: box.py refuses any other size), `box.py`, `score.py` and the `nceval` modules
    they import.

`score` (after a `run` without `--score-here`) shards the stored streams over K spot scoring
boxes (many workers each; scoring is not timed) and merges their records into the series'
`scores.jsonl`; each score record keeps its encode's series and stream hash (V23).

`run` shards the jobs over K timing boxes of one series (c8i.2xlarge spot by default;
`--on-demand` for on demand) (a seeded random shard and
order per box), and on each: puts the clips on tmpfs, runs `box.py` on vCPU 1 (as root, for
the cpuset cgroup), then, with `--score-here`, `score.py` on the same box after the timing
has ended; otherwise the streams come back for a separate scoring session. Records land in
`RUN/series/<series>/`; the report (`report.py`) reads them. A refusal on any box fails the
run loudly: the box's records are still downloaded for the audit.
"""

from __future__ import annotations

import argparse
import fnmatch
import hashlib
import io
import json
import os
import random
import shutil
import signal
import subprocess
import sys
import threading
import traceback
from pathlib import Path
from typing import Callable

REPO = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO / "eval"))
sys.path.insert(0, str(REPO / "tools" / "dev"))
from nceval import fairness  # noqa: E402
from aws_session import Session, SessionSpec, SharedClients, say  # noqa: E402

#: The nceval modules the box side imports (standard library, numpy, xxhash).
BOX_MODULES = ("__init__.py", "codecs.py", "streamstrip.py", "display.py", "yuv.py")
BOX_SCRIPTS = ("box.py", "pinning.py", "score.py")
TMPFS = "/mnt/nanocodec-clips"
#: The timing CPU (section 5); vCPU 0 keeps the system and the harness.
TIMING_CPU = 1
APT = "ffmpeg python3-numpy python3-xxhash util-linux zstd"
PURPOSE = "bench"
#: BP-3.10: the timing machine, on spot.
TIMING_TYPE, TIMING_REGION = "c8i.2xlarge", "eu-north-1"
#: The project's disk rule (eval/nceval/diskguard.py): no download below this much free.
MIN_FREE_BYTES = int(os.environ.get("NC_MIN_FREE_GIB", "200")) << 30


def check_free_disk(path: Path) -> None:
    """Refuse a run or scoring pass that would download onto a disk under the project's
    free-space floor (NC_MIN_FREE_GIB, default 200)."""
    free = shutil.disk_usage(path).free
    if free < MIN_FREE_BYTES:
        raise SystemExit(f"refused: {free >> 30} GiB free under {path}, below the "
                         f"{MIN_FREE_BYTES >> 30} GiB floor (NC_MIN_FREE_GIB)")
#: Boxes one driver process drives, one thread each (owner, 2026-11-24: one process per box
#: held about 6 GB of the PC for 124 boxes; threads share one interpreter and its boto3).
BOXES_PER_DRIVER = 20
#: Each driver process runs in its own memory-capped scope (PC rule: local processes under
#: systemd-run with MemoryMax).
SCOPE = ("systemd-run", "--user", "--scope", "-q", "-p", "MemoryMax=600M")
#: The last line of a box's log: done, or failed with its reason.
BOX_DONE, BOX_FAILED = "box done", "box failed: "


def sha256(path: Path) -> str:
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def commit() -> str:
    return subprocess.run(["git", "-C", str(REPO), "rev-parse", "HEAD"], capture_output=True,
                          text=True, check=True).stdout.strip()


def stage(run: Path, jobs_path: Path, bin_dir: Path, cfg_dir: Path, clips: Path,
          canaries: int) -> None:
    jobs = json.loads(jobs_path.read_text())
    out = run / "stage"
    if out.exists():
        raise SystemExit(f"refused: {out} exists (a staged run is frozen)")
    (out / "nceval").mkdir(parents=True)
    shutil.copytree(bin_dir, out / "bin", symlinks=False)
    shutil.copytree(cfg_dir, out / "cfg", symlinks=False)
    (out / "clips").mkdir()
    for name in sorted({j["input"] for j in jobs}):
        job = next(j for j in jobs if j["input"] == name)
        source = (clips / f"{name}.yuv.zst").resolve()  # zstd skips symbolic links
        frames_bytes = job["w"] * job["h"] * 3 // 2 * job["frames"]
        raw = subprocess.run(["zstd", "-dcq", str(source)], capture_output=True, check=True).stdout
        if len(raw) < frames_bytes:
            raise SystemExit(f"refused: {name} holds fewer than {job['frames']} frames")
        target = out / "clips" / f"{name}.yuv.zst"
        if len(raw) == frames_bytes:  # already exactly the jobs' frames: no copy (disk)
            target.symlink_to(source)
        else:
            subprocess.run(["zstd", "-q", "-o", str(target)], input=raw[:frames_bytes], check=True)
    for module in BOX_MODULES:
        target = out / "nceval" / module
        if module == "__init__.py":
            target.write_text('"""The nceval modules the box side imports (copied by fleet)."""\n')
        else:
            shutil.copy(REPO / "eval" / "nceval" / module, target)
    for script in BOX_SCRIPTS:
        shutil.copy(REPO / "tools" / "bench" / script, out / script)
    shutil.copy(jobs_path, run / "jobs.json")
    shutil.copy(jobs_path, out / "jobs.json")
    draw = random.Random("canaries").sample(jobs, min(canaries, len(jobs)))
    (out / "canaries.json").write_text(json.dumps(draw, indent=0))
    manifest = {"procedure_commit": commit(),
                "phase": {k: int(v) if v.isdigit() else v
                          for k, v in fairness.phase_values(fairness.load()).items()},
                "phase_name": fairness.load()["phase"]["current"],
                "binaries": {p.name: sha256(p) for p in sorted((out / "bin").iterdir())
                             if p.is_file()}}
    (run / "manifest.json").write_text(json.dumps(manifest, indent=1))
    shutil.copy(run / "manifest.json", out / "manifest.json")
    say(f"staged {len(jobs)} jobs over {len(list((out / 'clips').iterdir()))} clips in {out}")


def box_commands(series: str, shard: str, score_here: bool, workers: int,
                 encode_minutes: int = 60, discard: bool = False,
                 packed: int = 0) -> list[tuple[str, str, int]]:
    """(command, log, timeout minutes) for one box."""
    prepare = (f"sudo apt-get -qq update && sudo DEBIAN_FRONTEND=noninteractive apt-get -qq "
               f"install -y {APT} >/dev/null && sudo mkdir -p {TMPFS} && "
               f"sudo mount -t tmpfs -o size=90% tmpfs {TMPFS} && sudo chmod 777 {TMPFS} && "
               f"for c in bench/clips/*.yuv.zst; do zstd -dq \"$c\" -o {TMPFS}/$(basename \"$c\" .zst); "
               f"done && lscpu > bench/lscpu.txt && echo ready")
    encode = (f"(cd bench && sudo python3 -I box.py --jobs {shard} --manifest manifest.json "
              f"--cpu {TIMING_CPU} --series {series} --clips {TMPFS} --canaries canaries.json "
              f"--references references.json {'--discard-streams ' if discard else ''}"
              f"{f'--packed {packed} ' if packed else ''}"
              f"--out out)")
    steps = [(prepare, "bench/prepare.log", 15), (encode, "bench/encode.log", encode_minutes)]
    if score_here:
        steps.append((f"(cd bench && sudo python3 -I score.py --encodes out/encodes.jsonl "
                      f"--jobs jobs.json --clips {TMPFS} --out out --workers {workers})",
                      "bench/score.log", 60))
    return steps


class ThreadLogs(io.TextIOBase):
    """The driver's stdout: each box thread's prints go to that box's own log, anything else
    to the driver's."""

    def __init__(self, fallback) -> None:
        super().__init__()
        self.fallback, self.local = fallback, threading.local()

    def bind(self, log) -> None:
        self.local.log = log

    def write(self, text: str) -> int:
        target = getattr(self.local, "log", None) or self.fallback
        target.write(text)
        target.flush()
        return len(text)

    def flush(self) -> None:
        self.fallback.flush()


def driver_groups(indices: list[int], per: int = BOXES_PER_DRIVER) -> list[list[int]]:
    """The box indices of each driver process."""
    return [indices[i:i + per] for i in range(0, len(indices), per)]


def drive(logs: dict[int, Path], work: Callable[[int, threading.Event], None]) -> list[int]:
    """Run `work(index, stop)` for every box as a thread of this process, each printing to its
    own log, which ends with BOX_DONE or BOX_FAILED. SIGTERM or SIGHUP set `stop`, which fails
    every session's waits so each terminates its box. Returns the failed indices."""
    stop, failed = threading.Event(), []
    router = ThreadLogs(sys.stdout)

    def one(index: int) -> None:
        with open(logs[index], "a") as log:
            router.bind(log)
            try:
                work(index, stop)
                print(BOX_DONE)
            except BaseException as error:  # noqa: BLE001 - every failure is the box's result
                traceback.print_exc(file=log)
                print(BOX_FAILED + (str(error).strip().splitlines() or [type(error).__name__])[0])
                failed.append(index)

    previous = {sig: signal.signal(sig, lambda *_: stop.set())
                for sig in (signal.SIGTERM, signal.SIGHUP)}
    sys.stdout, original = router, sys.stdout
    try:
        threads = [threading.Thread(target=one, args=(index,)) for index in logs]
        for thread in threads:
            thread.start()
        for thread in threads:
            while thread.is_alive():  # a timed join, so the main thread still takes signals
                thread.join(1)
    finally:
        sys.stdout = original
        for sig, handler in previous.items():
            signal.signal(sig, handler)
    return sorted(failed)


def run_box(run: Path, series: str, index: int, shard: list[dict], a,
            stop: threading.Event | None = None, clients: SharedClients | None = None) -> None:
    # spot by default (BP-3.10: a reclaimed box's unfinished jobs are re-run by `missing`)
    spec = SessionSpec(region=a.region, instance_type=a.type, purpose=PURPOSE,
                       lifetime_minutes=a.lifetime, budget_usd=a.budget,
                       on_demand=a.on_demand and not a.packed, root_gb=a.root_gb, spill=False,
                       tags={"Owner": "bench", "Series": series})
    out = run / "series" / series / f"box{index}"
    staged = box_stage(run, index, shard)
    with Session(spec, stop, clients) as s:
        s.upload(staged, "bench")
        shard_path = out / "shard.json"
        out.mkdir(parents=True, exist_ok=True)
        shard_path.write_text(json.dumps(shard, indent=0))
        subprocess.run([*s.ssh_base(), "cat > bench/shard.json"], input=shard_path.read_bytes(),
                       check=True)
        try:
            for command, log, minutes in box_commands(series, "shard.json", a.score_here,
                                                      a.score_workers, a.lifetime - 15,
                                                      a.discard_streams, a.packed):
                s.run_detached(command, log, minutes, max_errors=0)
        finally:
            s.download("bench/out", out)


def score_box(run: Path, series: str, index: int, a, stop: threading.Event | None = None,
              clients: SharedClients | None = None) -> None:
    """One spot scoring box: the stage (decoders, clips, scripts), this shard's encode records
    and their streams; score.py with many workers; the scores back."""
    base = run / "series" / series
    encodes = [r for r in map(json.loads, (base / "encodes.jsonl").read_text().splitlines())
               if "stream" in r and "canary" not in r and "reference" not in r]
    done = scored(base)
    encodes = [r for r in encodes if needs_score(r, done, a.rescore)]
    clips = sorted({r["id"].split("|")[1] for r in encodes})
    mine = set(clips[index::a.boxes])  # whole clips per box: only its clips are uploaded
    shard = [r for r in encodes if r["id"].split("|")[1] in mine]
    work = base / f"score{a.tag}{index}"
    (work / "out" / "streams").mkdir(parents=True, exist_ok=True)
    (work / "out" / "encodes.jsonl").write_text("\n".join(map(json.dumps, shard)) + "\n")
    for r in shard:
        target = work / "out" / r["stream"]
        if not target.exists():
            target.symlink_to((base / r["stream"]).resolve())
    spec = SessionSpec(region=a.region, instance_type=a.type, purpose=PURPOSE,
                       lifetime_minutes=a.lifetime, budget_usd=a.budget, on_demand=False,
                       root_gb=a.root_gb, tags={"Owner": "bench", "Series": series})
    jobs = [j for j in json.loads((run / "jobs.json").read_text()) if j["input"] in mine]
    staged = box_stage(run, 1000 + index, jobs)
    with Session(spec, stop, clients) as s:
        s.upload(staged, "bench")
        s.upload(work / "out", "bench/out")
        prepare = box_commands(series, "-", False, 0)[0]
        s.run_detached(*prepare, max_errors=0)
        try:
            s.run_detached(f"(cd bench && python3 -I score.py --encodes out/encodes.jsonl "
                           f"--jobs jobs.json --clips {TMPFS} --out out --workers {a.score_workers})",
                           "bench/score.log", a.lifetime - 10, max_errors=0)
        finally:
            s.ssh("mkdir -p bench/scores && cp bench/out/scores.jsonl bench/scores/", check=False)
            s.download("bench/scores", work)


def needs_score(encode: dict, done: set[str], rescore: str | None) -> bool:
    """A stream is scored unless the series already has a valid score for it; `rescore`
    (fnmatch on the family) scores those families again (the later record wins in report)."""
    if rescore and fnmatch.fnmatchcase(encode["family"], rescore):
        return True
    return encode["id"] not in done


def score_hashes(base: Path) -> dict[str, str]:
    """{id: stream SHA-256} of the series' valid score records, read without their per-frame
    metrics (the full records run a driver out of memory)."""
    path = base / "scores.jsonl"
    out = {}
    if path.exists():
        with open(path) as f:
            for line in f:
                if line.strip() and '"refused"' not in line:
                    rec = json.loads(line[:line.index(', "frame_bytes"')] + "}")
                    out[rec["id"]] = rec["stream_sha256"]
    return out


def scored(base: Path) -> set[str]:
    """The ids the series already has a valid score for."""
    path = base / "scores.jsonl"
    done = set()
    if path.exists():
        with open(path) as f:
            for line in f:  # a score record carries per-frame metrics: read only its id
                if line.strip() and '"refused"' not in line:
                    done.add(json.loads(line[:line.index(', "')] + "}")["id"])
    return done


def merge_scores(run: Path, series: str, tag: str, boxes: int) -> None:
    """This scoring pass's records appended to the series' (a later record for an id wins)."""
    base = run / "series" / series
    dirs = [base / f"score{tag}{i}" for i in range(boxes)]
    lines = [line for d in dirs if (d / "scores.jsonl").exists()
             for line in (d / "scores.jsonl").read_text().splitlines() if line.strip()]
    with open(base / "scores.jsonl", "a") as out:
        out.write("\n".join(lines) + "\n")


#: BP-3.5 retention (coordinator, pending the owner): a Fixed QP stream is deleted from the PC
#: once it is scored and its SHA-256 and size are recorded (it is re-generable from its
#: recorded command, build and clip); CBR streams are kept.
PRUNE_OWNER = "tools.bench.fleet"


def prune(run: Path, series: str) -> tuple[int, int]:
    """Delete the series' scored Fixed QP streams, path by path, each through the retention
    guard; returns (files, bytes) removed."""
    sys.path.insert(0, str(REPO / "eval"))
    from nceval.retention import guard
    base = run / "series" / series
    jobs = {j["id"]: j for j in json.loads((run / "jobs.json").read_text())}
    encodes = {}
    for line in (base / "encodes.jsonl").read_text().splitlines():
        r = json.loads(line) if line.strip() else {}
        if "stream" in r and "canary" not in r and "reference" not in r:
            encodes[r["id"]] = r
    good = score_hashes(base)
    files = size = 0
    for job_id, enc in encodes.items():
        scored_hash = good.get(job_id)
        path = base / enc["stream"]
        if jobs.get(job_id, {}).get("mode") != "qp" or not scored_hash or not path.exists():
            continue
        if scored_hash != enc["stream_sha256"] or enc.get("bytes") is None:
            continue
        refused = guard(path, owner=PRUNE_OWNER)
        if refused:
            raise SystemExit(f"refused by retention: {refused}")
        size += path.stat().st_size
        path.unlink()
        files += 1
    return files, size


def dedupe_stage(run: Path, clips: Path) -> int:
    """Replace a staged clip copy by a link to its source when both decode to the same
    frames (BP-3.5: the stage keeps no second copy of a kept clip); returns bytes freed."""
    sys.path.insert(0, str(REPO / "eval"))
    from nceval.retention import guard
    decoded = lambda p: hashlib.sha256(subprocess.run(  # noqa: E731
        ["zstd", "-dcq", str(p)], capture_output=True, check=True).stdout).hexdigest()
    freed = 0
    for copy in sorted((run / "stage" / "clips").glob("*.yuv.zst")):
        source = (clips / copy.name).resolve()
        if copy.is_symlink() or not source.exists() or decoded(copy) != decoded(source):
            continue
        refused = guard(copy, owner=PRUNE_OWNER)
        if refused:
            raise SystemExit(f"refused by retention: {refused}")
        freed += copy.stat().st_size
        copy.unlink()
        copy.symlink_to(source)
    return freed


def missing(runs: list[Path], series: str) -> list[dict]:
    """The first run's planned jobs that no run coded (lost boxes, refusals): the jobs of a
    follow-up run, with the commands they were planned with."""
    coded = set()
    for run in runs:
        path = run / "series" / series / "encodes.jsonl"
        if path.exists():
            with open(path) as f:
                for line in f:
                    if '"stream_sha256"' in line and '"canary"' not in line \
                            and '"reference"' not in line:
                        coded.add(json.loads(line)["id"])
    return [j for j in json.loads((runs[0] / "jobs.json").read_text()) if j["id"] not in coded]


def tag_box(rec: dict, name: str) -> dict:
    """A record with its box's name; the box's header record keeps its facts as `box_info`."""
    if isinstance(rec.get("box"), dict):
        rec["box_info"] = rec["box"]
    return {**rec, "box": name}


def merge(run: Path, series: str) -> None:
    """The boxes' records into the series' `encodes.jsonl` and `scores.jsonl` (report input)."""
    base = run / "series" / series
    base.mkdir(parents=True, exist_ok=True)
    boxes = sorted(b for b in base.glob("box*") if b.is_dir())
    # each encode record names its box, so V6 can compare a box's canaries with its own
    encodes = [json.dumps(tag_box(json.loads(line), box.name)) for box in boxes
               if (box / "encodes.jsonl").exists()
               for line in (box / "encodes.jsonl").read_text().splitlines() if line.strip()]
    (base / "encodes.jsonl").write_text("\n".join(encodes) + "\n")
    scores = [line for box in boxes if (box / "scores.jsonl").exists()
              for line in (box / "scores.jsonl").read_text().splitlines() if line.strip()]
    if scores:  # scored on the timing boxes: appended (a later record for an id wins)
        with open(base / "scores.jsonl", "a") as out:
            out.write("\n".join(scores) + "\n")
    for box in sorted(base.glob("box*")):
        streams = box / "streams"
        if streams.exists():
            (base / "streams").mkdir(exist_ok=True)
            for f in streams.iterdir():
                f.rename(base / "streams" / f.name)


def shards(run: Path, series: str, boxes: int) -> list[list[dict]]:
    """Whole clips per box (a box's tmpfs holds only its own clips), the
    clips dealt in a seeded random order, and each box's jobs in a seeded random order."""
    jobs = json.loads((run / "jobs.json").read_text())
    clips = sorted({j["input"] for j in jobs})
    rng = random.Random(f"{series}-shards")
    rng.shuffle(clips)
    out = []
    for i in range(boxes):
        mine = set(clips[i::boxes])
        shard = [j for j in jobs if j["input"] in mine]
        rng.shuffle(shard)
        out.append(shard)
    return out


#: BP-3.6: the two timing references, one lighter on the memory system (x264 medium) and one
#: heavier (our AV1 medium), coded on the box's first clip at the 500 rung; neighbour
#: interference may hit them differently, and the report refuses a box whose two references
#: diverge. (x264 ultrafast, the lightest, codes a clip in well under 0.1 s: too short to time
#: to the residual target.)
REFERENCE_FAMILIES = ("x264-medium", "nanocodec-av1@medium")
REFERENCE_RUNG = 500


def references(shard: list[dict]) -> list[dict]:
    sys.path.insert(0, str(REPO / "tools" / "bench"))
    import plan
    first = shard[0]
    clip = {"name": first["input"], "width": first["w"], "height": first["h"], "fps": first["fps"],
            "source_kbps": float("inf")}  # a reference, not a ladder point: no source cap
    jobs = plan.plan([clip], list(REFERENCE_FAMILIES), "cbr", [REFERENCE_RUNG], first["frames"],
                     300)
    return [j for j in jobs if not j["anchor_extra"]]


def box_stage(run: Path, index: int, shard: list[dict]) -> Path:
    """The stage as one box sees it: everything but the clips, and its own clips (links)."""
    stage_dir, target = run / "stage", run / "boxstage" / str(index)
    (target / "clips").mkdir(parents=True, exist_ok=True)
    for entry in stage_dir.iterdir():
        if entry.name not in ("clips", "canaries.json") and not (target / entry.name).exists():
            (target / entry.name).symlink_to(entry.resolve())
    # V6's canaries come from the box's own jobs, so their clips are on its tmpfs
    count = len(json.loads((stage_dir / "canaries.json").read_text()))
    draw = random.Random(f"canaries-{index}").sample(shard, min(count, len(shard)))
    (target / "canaries.json").write_text(json.dumps(draw, indent=0))
    (target / "references.json").write_text(json.dumps(references(shard), indent=0))
    for name in sorted({j["input"] for j in shard}):
        link = target / "clips" / f"{name}.yuv.zst"
        if not link.exists():
            link.symlink_to((stage_dir / "clips" / link.name).resolve())
    return target


def common_args(a) -> list[str]:
    """The options a driver process passes on to its boxes."""
    return ["--series", a.series, "--type", a.type, "--region", a.region, "--boxes", str(a.boxes),
            "--budget", str(a.budget), "--lifetime", str(a.lifetime), "--root-gb", str(a.root_gb),
            "--score-workers", str(a.score_workers), "--tag", a.tag,
            *(["--rescore", a.rescore] if a.rescore else []),
            *(["--score-here"] if a.score_here else []),
            *(["--discard-streams"] if a.discard_streams else []),
            *(["--packed", str(a.packed)] if a.packed else []),
            *(["--on-demand"] if a.on_demand else [])]


def box_log(a, kind: str, index: int) -> Path:
    name = f"box{index}.log" if kind == "box" else f"score{a.tag}{index}.log"
    return a.run / "series" / a.series / name


def launch_drivers(a, kind: str) -> list[int]:
    """BOXES_PER_DRIVER boxes per driver process, each driver in its own capped scope; the
    indices of the boxes that failed (from the last line of each box's log)."""
    check_free_disk(a.run)
    (a.run / "series" / a.series).mkdir(parents=True, exist_ok=True)
    procs = []
    for group in driver_groups(list(range(a.boxes))):
        for index in group:
            box_log(a, kind, index).write_text("")
        log = a.run / "series" / a.series / f"driver-{kind}{a.tag}{group[0]}.log"
        argv = [*SCOPE, sys.executable, __file__, "drive", str(a.run), "--kind", kind,
                "--indices", ",".join(map(str, group)), *common_args(a)]
        procs.append(subprocess.Popen(argv, stdout=open(log, "w"), stderr=subprocess.STDOUT))
    for proc in procs:
        proc.wait()
    failed = []
    for index in range(a.boxes):
        lines = box_log(a, kind, index).read_text().strip().splitlines() or ["(no output)"]
        if lines[-1] != BOX_DONE:
            say(f"{kind} {index} failed: {lines[-1].removeprefix(BOX_FAILED)}")
            failed.append(index)
    return failed


def drive_step(a) -> None:
    """One driver process: its boxes as threads (`launch_drivers`)."""
    indices = [int(i) for i in a.indices.split(",")]
    logs = {index: box_log(a, a.kind, index) for index in indices}
    all_shards = shards(a.run, a.series, a.boxes) if a.kind == "box" else []
    clients = SharedClients()

    def work(index: int, stop: threading.Event) -> None:
        if a.kind == "box":
            run_box(a.run, a.series, index, all_shards[index], a, stop, clients)
        else:
            score_box(a.run, a.series, index, a, stop, clients)

    failed = drive(logs, work)
    if failed:
        raise SystemExit(f"boxes {failed} failed (their logs say why)")


def score(a) -> None:
    """Spot scoring boxes, BOXES_PER_DRIVER per driver process, then the scores merged."""
    failures = launch_drivers(a, "score")
    merge_scores(a.run, a.series, a.tag, a.boxes)
    if failures:
        raise SystemExit(f"refused: {len(failures)} of {a.boxes} scoring boxes failed")


def run(a) -> None:
    """Timing (or packed) boxes, BOXES_PER_DRIVER per driver process, then the merge."""
    failures = launch_drivers(a, "box")
    merge(a.run, a.series)
    jobs = sum(len(s) for s in shards(a.run, a.series, a.boxes))
    if failures:
        raise SystemExit(f"refused: {len(failures)} of {a.boxes} boxes failed (logs beside)")
    say(f"{a.series}: {jobs} jobs on {a.boxes} boxes; records in {a.run / 'series' / a.series}")


def main() -> None:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    sub = ap.add_subparsers(dest="step", required=True)
    st = sub.add_parser("stage")
    st.add_argument("run", type=Path)
    st.add_argument("--jobs", type=Path, required=True)
    st.add_argument("--bin", type=Path, required=True)
    st.add_argument("--cfg", type=Path, required=True)
    st.add_argument("--clips", type=Path, required=True, help="<name>.yuv.zst per clip")
    st.add_argument("--canaries", type=int, default=3, help="canary jobs per box (V6)")
    pr = sub.add_parser("prune")
    pr.add_argument("run", type=Path)
    pr.add_argument("--series", required=True)
    ms = sub.add_parser("missing")
    ms.add_argument("runs", type=Path, nargs="+")
    ms.add_argument("--series", required=True)
    ms.add_argument("--out", type=Path, required=True)
    dd = sub.add_parser("dedupe-stage")
    dd.add_argument("run", type=Path)
    dd.add_argument("--clips", type=Path, required=True)
    for name in ("run", "score", "drive"):
        add_run_args(sub.add_parser(name))
    a = ap.parse_args()
    if a.step == "stage":
        stage(a.run, a.jobs, a.bin, a.cfg, a.clips, a.canaries)
    elif a.step == "missing":
        jobs = missing(a.runs, a.series)
        a.out.write_text(json.dumps(jobs, indent=0))
        say(f"{len(jobs)} jobs over {len({j['input'] for j in jobs})} clips -> {a.out}")
    elif a.step == "dedupe-stage":
        say(f"dedupe: {dedupe_stage(a.run, a.clips) / 1e9:.1f} GB freed (BP-3.5)")
    elif a.step == "prune":
        files, size = prune(a.run, a.series)
        say(f"pruned {files} scored Fixed QP streams, {size / 1e9:.1f} GB (BP-3.5)")
    elif a.step == "drive":
        drive_step(a)
    elif a.step == "score":
        score(a)
    else:
        run(a)


def add_run_args(rn) -> None:
    rn.add_argument("run", type=Path)
    rn.add_argument("--indices", help="(drive) the boxes of this driver, comma-separated")
    rn.add_argument("--kind", choices=("box", "score"), help="(drive) timing or scoring boxes")
    rn.add_argument("--on-demand", action="store_true",
                    help="(run) timing boxes on demand; the default is spot (BP-3.10: reclaims "
                         "are filled by `missing`)")
    rn.add_argument("--packed", type=int, default=0,
                    help="(run) an untimed quality run, this many encodes at once (BP-3.8)")
    rn.add_argument("--discard-streams", action="store_true",
                    help="(run) a re-timing run: hashes and sizes only, no streams kept")
    rn.add_argument("--rescore", help="(score) score these families again (fnmatch)")
    rn.add_argument("--tag", default="", help="(score) a name for this scoring pass's dirs")
    rn.add_argument("--series", required=True)
    rn.add_argument("--type", default=TIMING_TYPE, help=f"default {TIMING_TYPE} (BP-3.10)")
    rn.add_argument("--region", default=TIMING_REGION, help=f"default {TIMING_REGION}")
    rn.add_argument("--boxes", type=int, default=1)
    rn.add_argument("--score-here", action="store_true")
    rn.add_argument("--score-workers", type=int, default=1)
    rn.add_argument("--budget", type=float, default=1.0)
    rn.add_argument("--lifetime", type=int, default=90)
    rn.add_argument("--root-gb", type=int, default=16)


if __name__ == "__main__":
    main()
