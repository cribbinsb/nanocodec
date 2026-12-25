#!/usr/bin/env python3
"""A change against its base over the whole active dev set (dev-A), with quality measured as the
screens measure it: real encodes, the standard scorer, the screens' per-clip BD-J. It codes on
the build box and scores on this PC's GPU, in minutes. It ranks and explains; it never adopts.

    python3 tools/dev/pool_ab.py run --codec h264 --preset veryfast --param a.b=1 \\
        [--base-param ...] [--binary BIN] [--base-binary BIN] [--frames 150] \\
        [--screen SCREEN.json ...] [--name NAME] [--json OUT]
    python3 tools/dev/pool_ab.py judge RUN [--screen SCREEN.json ...] [--json OUT]

How to call it from another worktree (it runs that worktree's own code and build):

    cd ~/nanocodec-data/worktrees/<yours> && nc-remote build of target/gate/nanocodec, then
    python3 tools/dev/pool_ab.py run --codec C --preset P --param X=V --priority landing \
        [--base-binary $(tools/dev/binary_for.sh main)/nanocodec] --json OUT

Each call gets its own run directory (ROOT/<worktree>-<time>-<codec>-<preset> unless
`--name`). Scoring takes the shared GPU scorer one chunk at a time through a first-come,
first-served queue: `--priority landing` callers go before `research` ones, between chunks.
A judged run keeps only its scores, its jobs and its result (`--keep-streams` keeps the
streams). The start line gives the plan's size and expected time.

Why (owner, 2026-12-03: "it takes MOMENTS to collect the stats from 20 clips, or 100, or
500"): a per-block replay of a rule predicts its CPU (rank r 0.82-0.93 against the screens)
but not its quality (r about 0.1-0.3: what a skip does to the frames that predict from it is
not in a single-frame record). The quality evaluator is a whole-pool pair of real encodes.
First validation (2026-12-03, H.264 veryfast skip test, 162 clips at 150 frames, 9.4 min):
against the 16 clips of its local screen, rank r +0.99, mean dJ +1.29 % here and +1.22 % there.

- **Clips:** every usable clip of the active dev set (dev-A) (`fit_gate.clip_entries`), each at the
  window `--frames` (the screens' short window, 150, by default).
- **Jobs:** the screen's own (`devscreen.screen_jobs`): the benchmark's CBR command on the
  ladder, with base and candidate twins and the candidate's `--param` on top of `--base-param`.
  Both sides use one build (`--binary`, default the worktree's gate build) unless
  `--base-binary` is given.
- **Encodes (build box):** the fast loop's coder (`localscreen.py fastloop --no-count`, one
  encode per CPU), untimed and uncounted. The box keeps its own store of the clips' first
  frames (BOX_STORE). A clip it lacks is made here, sent, and deleted here at once.
- **Scores (this PC):** `fleet.py score` (the screens' GPU scorer) in a memory-capped scope,
  CHUNK clips a pass, so only a few raw clips are staged at a time. Each pass waits while a
  local screen runs (`local_screen_running`). Each pass is first checked against the disk floor
  (`nceval.diskguard`) and this tool's cap (DISK_CAP_BYTES over its root).
- **Judge:** the screens' per-clip quality (`devscreen.clip_quality`: BD-J over PSNR-YUV, VMAF
  v1 and MS-SSIM, with the benchmark's view rules): pooled, per content class and the worst
  clips. With `--screen`, it also gives the per-clip rank correlation with those screens' dJ.
- **Where:** the runs live in ROOT, the agents' swept scratch (`tools/dev/retention.toml`).
  A run keeps its streams and scores, about 0.5 GB.
"""

from __future__ import annotations

import argparse
import atexit
from concurrent.futures import ThreadPoolExecutor
import json
import math
import os
import shutil
import signal
import subprocess
import sys
import tempfile
import time
from pathlib import Path

import numpy as np

REPO = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO / "eval"))
sys.path.insert(0, str(REPO / "tools" / "bench"))
sys.path.insert(0, str(REPO / "tools" / "dev"))
import devscreen  # noqa: E402
import fit_gate  # noqa: E402
import localscreen  # noqa: E402
import refcache  # noqa: E402
import skip_model  # noqa: E402  (screen_clips, spearman)
from nceval import devclips, devsets, diskguard, perframe, rate_warnings, scorerphases  # noqa: E402

DATA = Path.home() / "nanocodec-data"
#: The runs: the agents' scratch, swept when finished (retention.toml).
ROOT = DATA / "scratch" / "pool-ab"
REMOTE = DATA / "bin" / "nc-remote"
#: The box's store of the clips' first frames, per window (under the box's home).
BOX_STORE = "nanocodec-data/work/pool-ab/clips-{frames}"
#: The worktree's gate build (`nc-remote` fetches it here).
GATE_BUILD = REPO / "target" / "gate" / "nanocodec"
#: The build box's disk floor for the coder's clip store (its disk is 193 GiB; nc-remote
#: clears old job trees under 40 GiB free; the PC's 200 GiB floor is the PC's).
BOX_MIN_FREE_GIB = 40
#: Encodes at once on the build box (48 CPUs, two left to the harness).
BOX_WORKERS = 46
#: The scope the local scorer runs in (fleet.require_capped_scope).
SCORE_MEMORY = "4G"
#: Clips a scoring pass stages (raw, up to ~0.25 GB a 720p clip at 150 frames).
CHUNK = 12
#: This tool's own disk cap over ROOT and the scorer's staging.
DISK_CAP_BYTES = 10 * 1024**3
#: How often the scorer looks again while a local screen runs, and the longest a landing
#: candidate waits for one.
QUIET_POLL_S = 30
LANDING_WAIT_S = 300
#: A run's owner process (`prune_dead_runs`).
OWNER = "owner.pid"


#: Box minutes per 1,000 encodes of 150 frames (measured 2026-12-03 on the 48-CPU box:
#: H.264 veryfast about 1, AV1 slower about 5); other rungs between.
BOX_MINUTES_PER_1000 = {"ultrafast": 0.8, "veryfast": 1.0, "faster": 1.5, "fast": 2.0,
                        "medium": 2.5, "slow": 3.5, "slower": 5.0, "veryslow": 7.0}
#: Scoring seconds per stream on the shared GPU scorer when it is free (measured: 1,296
#: streams in about 8 min).
SCORE_S_PER_STREAM = 0.4


def binary_arg(text: str) -> Path:
    """A binary argument resolved at launch: a path, or a commit (built when missing);
    build_cache.binary_arg. Imported here only: the box runs this tool on paths."""
    import build_cache  # beside this file
    return build_cache.binary_arg(text)

def box_minutes(preset: str, encodes: int) -> float:
    return BOX_MINUTES_PER_1000.get(preset, 3.0) * encodes / 1000


def pool_clips(frames: int, one_in: int = 1, confirm: bool = False) -> list[dict]:
    """The whole active dev set's clip entries (dev-A; with `confirm` dev-B's), each coded at
    `frames` (its own length if shorter); with `one_in` N, every Nth of them in name order
    (the name starts with the source): a fixed share, which nobody picks."""
    entries = (devclips.dev_set_entries(devscreen.prepared_frames(), devsets.CONFIRMATION)
               if confirm else fit_gate.clip_entries(None))
    clips = sorted(entries, key=lambda c: c["name"])
    return [{**c, "frames_available": min(frames, c["frames_available"])}
            for c in clips[::one_in]]


def window(job: dict, frames: int) -> dict:
    """`job` coded at `frames` frames when its clip is coded shorter than the screens' window
    (`--frames` under it): the plan always codes the short window."""
    if job["frames"] <= frames:
        return job
    argv = list(job["argv"])
    argv[argv.index("--frames") + 1] = str(frames)
    return {**job, "frames": frames, "windows": [frames], "argv": argv}


def make_run(a, clips: list[dict]) -> Path:
    """The run directory: jobs (the screen's, its binaries inside the run), the clips (links to
    the dev screen's raw clips, which the scorer reads here; the box links its own store) and
    the arm."""
    run = ROOT / a.name
    (run / "stage" / "clips").mkdir(parents=True)
    (run / "series" / localscreen.SERIES).mkdir(parents=True)
    (run / "bin").mkdir()
    names = {}
    for side, binary in {"cand": a.binary, "base": a.base_binary or a.binary}.items():
        names[side] = f"nanocodec-{devscreen.fleet.sha256(binary)[:12]}"
        if not (run / "bin" / names[side]).exists():
            shutil.copy2(binary, run / "bin" / names[side])
    jobs = []
    coded = {c["name"]: c["frames_available"] for c in clips}
    for job in devscreen.screen_jobs(a.codec, a.preset, a.param, a.base_param, clips):
        job = window(job, coded[job["input"]])
        side = "cand" if job["family"].endswith(devscreen.CAND_SUFFIX) else "base"
        binary = run / "bin" / names[side]
        jobs.append({**job, "id": f"{a.name}/{job['id']}",
                     "argv": [f"{{BIN}}/{names[side]}", *job["argv"][1:]],
                     "binary_source": str(binary),
                     "binary_sha256": devscreen.fleet.sha256(binary)})
    (run / "jobs.json").write_text(json.dumps(jobs, indent=0) + "\n")
    for clip in clips:
        name = f"{clip['name']}.yuv.zst"
        (run / "stage" / "clips" / name).symlink_to(fit_gate.DEV_CLIPS / name)
    (run / "arm.json").write_text(json.dumps({
        "codec": a.codec, "preset": a.preset, "params": a.param, "base_params": a.base_param,
        "binary": str(a.binary), "base_binary": str(a.base_binary or a.binary),
        "frames": a.frames, "clips": len(clips)}, indent=1) + "\n")
    return run


#: CPU niceness of the box job, by the run's priority. A run codes with BOX_WORKERS inside
#: one nc-remote slot (2026-12-03: 46 encodes held a 48-vCPU box at load 63 and starved four
#: other agents' builds and checks); niced, they take only the CPUs nobody else wants, so a
#: whole idle box still serves them and every other job (nice 0) goes first. The box
#: schedules each job's session as one autogroup (sched_autogroup_enabled=1), where a
#: process's own nice weighs only against its session, so the job sets its autogroup's nice.
BOX_NICE = {"landing": 10, "research": 19}


def box_script(run: Path, frames: int, clips: list[str] = (), priority: str = "research",
               store: str | None = None) -> str:
    """The box's job: the run's binaries and clips made the box's own, then every encode
    (niced by `priority`, BOX_NICE). `store` is the box's clip store under its home (default
    BOX_STORE at `frames`; nceval.curvecheck keeps the held-out clips in its own)."""
    relative = run.relative_to(Path.home())
    store = store or BOX_STORE.format(frames=frames)
    rebase = ("import json,os,sys; p,s=sys.argv[1],sys.argv[2]; "
              "j=json.load(open(p+'/jobs.json')); "
              "[x.update(binary_source=p+'/bin/'+os.path.basename(x['binary_source'])) "
              "for x in j]; json.dump(j, open(p+'/jobs.json','w')); c=p+'/stage/clips'; "
              "[(os.remove(c+'/'+n), os.symlink(s+'/'+n, c+'/'+n)) for n in os.listdir(c)]")
    names = " ".join(clips)
    check = (f"mkdir -p $S; M=''; for c in {names}; do [ -f $S/$c.yuv.zst ] || M=\"$M $c\"; "
             f"done; if [ -n \"$M\" ]; then echo {MISSING}$M; exit 3; fi; ") if clips else ""
    return (f"set -e; echo {BOX_NICE[priority]} > /proc/self/autogroup || true; "
            f"R=$HOME/{relative}; S=$HOME/{store}; {check}"
            f"python3 -c \"{rebase}\" $R $S; "
            f"NC_MIN_FREE_GIB={BOX_MIN_FREE_GIB} nice -n {BOX_NICE[priority]} "
            f"python3 tools/bench/localscreen.py fastloop $R "
            f"--workers {BOX_WORKERS} --no-count")


#: The box job's word for clips its store lacks (`box_script`): the caller sends them.
MISSING = "POOL_AB_MISSING"
#: One sender at a time builds and uploads the shared copy of the clips' first frames.
SEND_LOCK = DATA / "run" / "pool-ab-send.lock"
#: nc-remote refuses a job over 15 min without a reason; a whole-pool run gives this one.
JUSTIFY = ("pool_ab.py: one whole-pool A/B (every dev-A clip, base and candidate), the "
           "quality evaluator for landing candidates and research; the box's own CPUs")


def run_on_box(command: list[str]) -> tuple[int, str]:
    """Run an nc-remote command, echoing and keeping its output."""
    lines = []
    with subprocess.Popen(command, cwd=REPO, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                          text=True) as job:
        for line in job.stdout:
            print(line, end="", flush=True)
            lines.append(line)
    return job.returncode, "".join(lines)


def encode_on_box(run: Path, clips: list[dict], frames: int, expect_minutes: int,
                  priority: str = "research", store: str | None = None,
                  justify: str | None = None) -> None:
    """The run's encodes on the build box. The box job first checks its clip store; clips it
    lacks (a new or an overflow box) are copied here once from the run's staged clips, under a
    lock, sent with the job, and deleted here right after. The series comes back. A refusal or
    failure stops the run loudly."""
    relative = run.relative_to(Path.home())
    by_name = {c["name"]: c for c in clips}
    store = store or BOX_STORE.format(frames=frames)
    sent = Path.home() / store
    for _ in range(3):
        # Its own name on the box: two runs of one worktree under its default name sync into
        # one source copy at once and break each other's transfer.
        command = [str(REMOTE), "run", "--expect-minutes", str(expect_minutes),
                   "--name", f"pool-{run.name}",
                   "--justify", justify or JUSTIFY, "--data", str(run),
                   "--fetch", f"~/{relative}/series",
                   "--", "bash", "-c", box_script(run, frames, sorted(by_name), priority, store)]
        code, output = run_on_box(command)
        lacking = [n for line in output.splitlines() if line.startswith(MISSING)
                   for n in line.split()[1:]]
        if not lacking:
            if code:
                raise SystemExit(f"refused or failed on the box (exit {code}): see the lines "
                                 "above")
            return
        print(f"the box lacks {len(lacking)} clips: sending them once", flush=True)
        send_clips(run, [by_name[n] for n in lacking if n in by_name], sent, expect_minutes,
                   justify)
    raise SystemExit("the box still lacks clips after three sends")


def staged_source(run: Path, clip: str) -> Path:
    """The compressed raw clip the run staged for `clip` (a link in its stage, made by
    `make_run` here or by nceval.curvecheck): what the box codes and the scorer reads."""
    return (run / "stage" / "clips" / f"{clip}.yuv.zst").resolve()


def send_clips(run: Path, clips: list[dict], sent: Path, expect_minutes: int,
               justify: str | None = None) -> None:
    """Copy `clips`' first frames to `sent` and upload them to the box's store, under the
    send lock (concurrent runs send once), then delete the copies here."""
    import fcntl
    SEND_LOCK.parent.mkdir(parents=True, exist_ok=True)
    with open(SEND_LOCK, "w") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        sent.mkdir(parents=True, exist_ok=True)
        try:
            for n, clip in enumerate(clips, 1):
                target = sent / f"{clip['name']}.yuv.zst"
                size = clip["width"] * clip["height"] * 3 // 2 * clip["frames_available"]
                copy_frames(staged_source(run, clip["name"]), target, size)
                if n % 20 == 0 or n == len(clips):
                    print(f"  copied {n} of {len(clips)} clips", flush=True)
            code, _ = run_on_box([str(REMOTE), "run", "--expect-minutes", str(expect_minutes),
                                  "--justify", justify or JUSTIFY, "--data", str(sent), "--",
                                  "true"])
            if code:
                raise SystemExit(f"uploading the clips failed (exit {code})")
        finally:
            shutil.rmtree(sent, ignore_errors=True)


def copy_frames(source: Path, target: Path, size: int) -> None:
    """The first `size` bytes of `source` (.yuv.zst) as `target` (.yuv.zst), made under this
    process's own name and renamed into place (two runs staging one clip at once no longer
    collide); a target already there is kept."""
    if target.exists():
        return
    part = target.with_name(f".{target.name}.{os.getpid()}")
    raw = part.with_suffix(".yuv")
    try:
        fit_gate.write_frames(source, raw, size)
        subprocess.run(["zstd", "-q", "-3", "-T2", "-f", "--rm", str(raw), "-o", str(part)],
                       check=True)
        os.replace(part, target)
    finally:
        raw.unlink(missing_ok=True)
        part.unlink(missing_ok=True)


def check_cap(where: Path, priority: str = "research", root: Path | None = None) -> None:
    """The disk floor and the cap over the caller's runs (`root`), before anything is staged:
    dead runs' streams are pruned first; a landing candidate is never refused by the cap (only
    by the floor)."""
    root = root or ROOT
    diskguard.check_disk(where)
    prune_dead_runs(root)
    used = diskguard.directory_bytes(root) if root.exists() else 0
    if used > DISK_CAP_BYTES:
        why = (f"{root} holds {used / 1e9:.1f} GB, over the {DISK_CAP_BYTES / 1e9:.0f} GB "
               "cap (live runs' streams)")
        if priority == "landing":
            print(f"note: {why}; a landing candidate goes on", flush=True)
            return
        raise SystemExit(f"refused: {why}: wait for them to be judged")


def prune_dead_runs(root: Path | None = None) -> None:
    """Remove the streams, binaries and staging of the runs under `root` whose owner process
    is gone (judged runs drop theirs at judge time): their jobs, scores and result stay."""
    root = root or ROOT
    if not root.exists():
        return
    for run in root.iterdir():
        owner = run / OWNER
        if not owner.exists():
            continue
        try:
            alive = pid_alive(int(owner.read_text().split()[0]))
        except ValueError:
            alive = False
        if alive:
            continue
        for part in (run / "series" / localscreen.SERIES / "streams", run / "bin"):
            shutil.rmtree(part, ignore_errors=True)
        for staged in run.glob("tmp*"):
            shutil.rmtree(staged, ignore_errors=True)
        owner.unlink(missing_ok=True)


def local_screen_running(proc: Path = Path("/proc")) -> bool:
    """Whether a timed local screen runs: a Python process of `nceval.quick` (local by
    default: not `--paid`, not `--fast-loop`) or of `localscreen.py encode`. Only interpreters
    count: a shell whose command line merely names them (an agent's wait loop) does not."""
    for entry in proc.iterdir():
        if not entry.name.isdigit():
            continue
        try:
            args = (entry / "cmdline").read_bytes().split(b"\0")
        except OSError:
            continue
        args = [a.decode(errors="replace") for a in args if a]
        if not args or not Path(args[0]).name.startswith("python"):
            continue
        # A timed local screen only: an instruction fast loop (`--fast-loop`) is untimed and
        # perf-counted, a paid screen (`--paid`) times on the boxes.
        quick = "nceval.quick" in args and "--paid" not in args and "--fast-loop" not in args
        timed = any(a.endswith("localscreen.py") for a in args) and "encode" in args
        if quick or timed:
            return True
    return False


#: The scorer queue: one ticket per waiting chunk, `<priority>-<time>-<pid>`; the first
#: ticket in sorted order whose process lives scores next, under the lock.
QUEUE = DATA / "run" / "pool-ab-queue"
PRIORITIES = {"landing": "0", "research": "1"}


#: Chunks scored at once. One VMAFx server peaks at four to six concurrent runs (about
#: 1,460-1,490 frames/s at 720p; docs/handoff/vmafx-gpu.md) and runs at most six, so four
#: turns of a few workers each keep the card busy where one left it mostly idle.
TURNS = 4


class ScorerTurn:
    """A chunk's turn at the shared GPU scorer: up to TURNS at once, first come, first served,
    landing candidates before research (`--priority`); research takes a turn only when fewer
    than TURNS landing chunks want one. Turns are taken between chunks, so a long research run
    yields."""

    def __init__(self, priority: str, turns: int = TURNS) -> None:
        QUEUE.mkdir(parents=True, exist_ok=True)
        stamp = f"{PRIORITIES[priority]}-{time.time():017.6f}-{os.getpid()}"
        self.ticket = QUEUE / stamp
        self.turns = turns
        self.lock = None

    def live(self) -> list[str]:
        return live_tickets()

    def __enter__(self) -> "ScorerTurn":
        import fcntl
        self.ticket.write_text(process_start(os.getpid()) or "")
        OWN_TICKETS.add(self.ticket)
        said = False
        while True:
            live = self.live()
            if self.ticket.name in live[:self.turns]:
                # One of the TURNS slot locks: a ticket in the first TURNS still waits while
                # every slot is held (a finished turn's ticket goes before its slot frees).
                for slot in range(self.turns):
                    handle = open(QUEUE / f".slot{slot}", "w")
                    try:
                        fcntl.flock(handle, fcntl.LOCK_EX | fcntl.LOCK_NB)
                    except BlockingIOError:
                        handle.close()
                        continue
                    self.lock = handle
                    return self
            if not said:
                ahead = live.index(self.ticket.name) if self.ticket.name in live else 0
                print(f"scorer queue: {ahead} ahead, {self.turns} at once", flush=True)
                said = True
            time.sleep(2)

    def __exit__(self, *_) -> None:
        self.ticket.unlink(missing_ok=True)
        OWN_TICKETS.discard(self.ticket)
        if self.lock:
            self.lock.close()


#: This process's tickets in the queue: removed at exit and on a kill (`drop_own_tickets`).
OWN_TICKETS: set[Path] = set()


def drop_own_tickets(*_) -> None:
    for ticket in list(OWN_TICKETS):
        ticket.unlink(missing_ok=True)


def exit_on_signal(signum: int, _frame) -> None:
    """A kill (SIGTERM, a closed terminal) removes this process's tickets at once: the chunks'
    threads may sit in a scoring pass for minutes, which a normal exit would wait for."""
    drop_own_tickets()
    os._exit(128 + signum)


def live_tickets() -> list[str]:
    """The queue's tickets whose process still runs, in queue order; a dead process's ticket
    (killed, or ended past its cleanup) is removed here, at every read (2026-12-03: dead
    tickets were counted as runs waiting, and removed by hand three times in one evening)."""
    live = []
    for ticket in (QUEUE.iterdir() if QUEUE.exists() else []):
        if not ticket.name[0].isdigit():
            continue
        try:
            started = ticket.read_text().strip()
        except FileNotFoundError:
            continue  # its owner finished meanwhile
        if ticket_owner_alive(int(ticket.name.rsplit("-", 1)[1]), started):
            live.append(ticket.name)
        else:
            ticket.unlink(missing_ok=True)
    return sorted(live)


def process_start(pid: int, proc: Path = Path("/proc")) -> str | None:
    """The kernel's start time of `pid` (/proc/PID/stat field 22), None when it is gone:
    with the PID it names one process, whatever it calls itself (pytest-xdist workers
    retitle themselves, so a command-line check removed a live worker's own ticket and its
    test waited forever, 2026-12-03)."""
    try:
        stat = (proc / str(pid) / "stat").read_text()
    except OSError:
        return None
    return stat.rsplit(")", 1)[1].split()[19]


def ticket_owner_alive(pid: int, started: str, proc: Path = Path("/proc")) -> bool:
    """Whether the ticket's owner still runs: `pid` exists and, when the ticket recorded
    its start time, started then (a reused PID does not keep a dead ticket)."""
    now = process_start(pid, proc)
    return now is not None and (not started or now == started)


def pid_alive(pid: int) -> bool:
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        return False
    except PermissionError:
        return True
    return True


def wait_quiet(priority: str = "research") -> None:
    """Wait while a timed local screen runs (its cores and the GPU are its own); a landing
    candidate waits at most LANDING_WAIT_S, then scores anyway."""
    started = time.monotonic()
    while local_screen_running():
        if priority == "landing" and time.monotonic() - started > LANDING_WAIT_S:
            print(f"a timed local screen still runs after {LANDING_WAIT_S // 60} min: "
                  "a landing candidate scores anyway", flush=True)
            return
        print("a timed local screen is running: scoring waits", flush=True)
        time.sleep(QUIET_POLL_S)


def score(run: Path, priority: str = "research", env: dict[str, str] | None = None,
          root: Path | None = None) -> None:
    """The screens' local scorer over the run, CHUNK clips a pass, in a capped scope (`env`:
    the scorer's environment, default `score_env()`; `root`: the caller's runs, whose dead
    runs are pruned and whose size is capped)."""
    records = localscreen.read_records(run / "series" / localscreen.SERIES / "encodes.jsonl")
    by_clip: dict[str, list[str]] = {}
    for r in records:
        if "stream_sha256" in r:
            by_clip.setdefault(r["id"].split("|")[1], []).append(r["id"])
    clips = sorted(by_clip)
    jobs = {j["input"]: j for j in json.loads((run / "jobs.json").read_text())}
    done = scored_ids(run)
    chunks = [[c for c in clips[first:first + CHUNK] if any(i not in done for i in by_clip[c])]
              for first in range(0, len(clips), CHUNK)]

    def one(index: int) -> None:
        wait_quiet(priority)
        check_cap(run, priority, root)
        ids = [i for c in chunks[index] for i in by_clip[c]]
        context = {"run": run.name, "tag": f"c{index}", "streams": len(ids)}
        asked = time.time()
        with ScorerTurn(priority):
            scorerphases.record("turn_wait", asked, time.time(), **context)
            with scorerphases.phase("turn_held", **context):
                score_chunk(run, jobs, chunks[index], ids, tag=f"c{index}", env=env)

    with ThreadPoolExecutor(RUN_PASSES) as pool:
        list(pool.map(one, [i for i, chunk in enumerate(chunks) if chunk]))


#: A run's chunks scored at once (each its own turn and pass; the PC scores up to
#: localscore.LOCAL_PASSES passes in all, as many as TURNS). Two (2026-12-03: 500-1,100
#: frames/s a pass); one chunk at a time left half of the card idle between a lone run's
#: chunks.
RUN_PASSES = 2


def score_chunk(run: Path, jobs: dict, chunk: list[str], ids: list[str], tag: str = "",
                env: dict[str, str] | None = None) -> None:
    """One chunk through `fleet.py score`: its clips' coded frames staged for it alone."""
    # The scorer reads the reference from the run's stage: the coded frames only (a
    # longer source is refused, "frame counts differ"), raw, from the prepared references
    # every run shares (refcache: decoded once per clip and window, never re-compressed).
    staged = [run / "stage" / "clips" / f"{clip}.yuv" for clip in chunk]
    try:
        with tempfile.NamedTemporaryFile("w", suffix=".json", dir=run) as chosen:
            with scorerphases.phase("stage_references", run=run.name, tag=tag, clips=len(chunk)):
                for clip, link in zip(chunk, staged):
                    job = jobs[clip]
                    # a hard link of the pass's own: another pass's prune cannot take it from
                    # a queued worker, and prune leaves the cached file while it is staged
                    refcache.stage(staged_source(run, clip),
                                   job["w"] * job["h"] * 3 // 2 * job["frames"], link)
            json.dump(ids, chosen)
            chosen.flush()
            subprocess.run(["systemd-run", "--user", "--scope", "--quiet", "-p",
                            f"MemoryMax={SCORE_MEMORY}", sys.executable,
                            str(REPO / "tools" / "bench" / "fleet.py"), "score", str(run),
                            "--series", localscreen.SERIES, "--ids", chosen.name,
                            *(["--tag", tag] if tag else [])],
                           check=True, cwd=REPO, env=env or score_env())
    finally:
        for link in staged:  # the pass is over: the cache may prune its references again
            link.unlink(missing_ok=True)


#: pool_ab's own index of scored streams (localscore.copy_known): a stream already scored by
#: any run (the same SHA-256: a base arm coded again by the same build) is copied, not scored
#: again, so a second candidate against one base scores only its own arm.
SCORE_INDEX = DATA / "cache" / "pool-ab-score-index"


def score_env(root: Path = ROOT, index: Path = SCORE_INDEX) -> dict[str, str]:
    """The scorer's environment: the index of scored streams over the runs under `root`."""
    return {**os.environ, "NC_BENCH_SCORE_INDEX": str(index), "NC_BENCH_SCORE_ROOT": str(root)}


def scored_ids(run: Path) -> set[str]:
    """The stream ids the run's series has a valid score for: an id whose last record is a
    refusal is scored again (2026-12-03: 392 VP9 streams refused while the scorer was broken
    stayed "done", and 48 clips silently fell out of the judged table)."""
    path = run / "series" / localscreen.SERIES / "scores.jsonl"
    last = {r["id"]: r for r in localscreen.read_records(path) if "id" in r}
    return {i for i, r in last.items() if perframe.has_scores(r) and "refused" not in r}


def rate_warning_banner(run: Path) -> dict[str, dict]:
    """Print a loud banner for the run's encodes whose encoder warned that rate control was
    grossly wrong (box.py `rate_warnings`, nceval.rate_warnings); return them by id."""
    records = localscreen.read_records(run / "series" / localscreen.SERIES / "encodes.jsonl")
    warned = {r["id"]: r["rate_warnings"] for r in records if r.get("rate_warnings")}
    if warned:
        print(rate_warnings.banner(run.name, warned), flush=True)
    return warned


def judge(run: Path, screens: list[str], allow_partial: bool = False) -> dict:
    """Per clip quality (BD-J, %), pooled, per class, worst, and against the screens. Every
    clip of the run without a figure is named; unless every clip has one (or
    `allow_partial`), there is no table: its first line says NO TABLE."""
    rate_warning_banner(run)
    jobs = json.loads((run / "jobs.json").read_text())
    base = next(j["family"] for j in jobs if not j["family"].endswith(devscreen.CAND_SUFFIX))
    cand = base + devscreen.CAND_SUFFIX
    quality, _ = devscreen.clip_quality(devscreen.load_points(run), base, cand)
    classes = {j["input"]: j.get("class", "") for j in jobs}
    clips = {c: {"dj_pct": devscreen.pct(v), "class": classes.get(c, "")}
             for c, v in quality.items() if isinstance(v, float)}
    missing = {c: (quality[c] if c in quality else "no scores")
               for c in sorted(classes) if c not in clips}
    out = {"run": str(run), "clips": clips, "missing": missing, "complete": not missing,
           "pooled": summary(list(clips.values())),
           "classes": {k: summary([v for v in clips.values() if v["class"] == k])
                       for k in sorted({v["class"] for v in clips.values()})},
           "worst": sorted(clips, key=lambda c: -clips[c]["dj_pct"])[:8], "screens": []}
    pooled = out["pooled"]
    if missing:
        print(f"{'PARTIAL' if allow_partial else 'NO TABLE'}: {run.name}: {len(missing)} of "
              f"{len(classes)} clips missing: {', '.join(missing)}")
        if not allow_partial:
            return out
    print(f"{run.name}: {len(clips)} clips judged ({len(missing)} without a figure); dJ "
          f"{pooled['dj_pct']:+.2f} % [{pooled['dj_low']:+.2f}, {pooled['dj_high']:+.2f}]")
    for name, line in out["classes"].items():
        print(f"  {name or '(no class)':10} {line['clips']:3} clips: dJ {line['dj_pct']:+.2f} %")
    print("  worst: " + ", ".join(f"{c} {clips[c]['dj_pct']:+.2f}" for c in out["worst"]))
    for screen in screens:
        _, screened = skip_model.screen_clips(Path(screen))
        both = [c for c in screened if c in clips]
        line = {"screen": screen, "clips": len(both),
                "spearman": skip_model.spearman([screened[c][0] for c in both],
                                                [clips[c]["dj_pct"] for c in both]),
                "screen_dj": float(np.mean([screened[c][0] for c in both])) if both else math.nan,
                "pool_ab_dj": float(np.mean([clips[c]["dj_pct"] for c in both])) if both
                else math.nan}
        out["screens"].append(line)
        print(f"  against {Path(screen).name}: {len(both)} clips, rank r {line['spearman']:+.2f}; "
              f"screen dJ {line['screen_dj']:+.2f}, here {line['pool_ab_dj']:+.2f}")
    return out


def summary(lines: list[dict]) -> dict:
    """Mean dJ (%) over `lines` and its 95 % interval."""
    dj = np.array([v["dj_pct"] for v in lines])
    if not dj.size:
        return {"clips": 0, "dj_pct": math.nan, "dj_low": math.nan, "dj_high": math.nan}
    half = 1.96 * dj.std(ddof=1) / math.sqrt(dj.size) if dj.size > 1 else math.nan
    return {"clips": int(dj.size), "dj_pct": float(dj.mean()), "dj_low": float(dj.mean() - half),
            "dj_high": float(dj.mean() + half)}


def run(a) -> None:
    started = time.monotonic()
    a.name = a.name or time.strftime(f"{REPO.name}-%Y%m%d-%H%M%S-{a.codec}-{a.preset}")
    clips = pool_clips(a.frames, a.one_in, a.confirm)
    missing = [c for c in clips if not (fit_gate.DEV_CLIPS / f"{c['name']}.yuv.zst").exists()]
    if missing:  # about 10 s a clip (one decode of its frames), as fit_gate's record does
        print(f"making {len(missing)} raw clips in {fit_gate.DEV_CLIPS} first", flush=True)
        devscreen.make_clips(missing)
    # A run already made (an earlier call stopped after it) is taken up where it stopped.
    run_dir = ROOT / a.name
    if not (run_dir / "jobs.json").exists():
        check_cap(ROOT.parent, a.priority)
        make_run(a, clips)
    (run_dir / OWNER).write_text(f"{os.getpid()}\n")
    encodes = len(json.loads((run_dir / "jobs.json").read_text()))
    print(f"plan: {a.name}: {len(clips)} clips at {a.frames} frames, {encodes} encodes on the "
          f"build box (about {box_minutes(a.preset, encodes):.0f} min), scored on this PC's "
          f"GPU {CHUNK} clips a pass (about {encodes * SCORE_S_PER_STREAM / 60:.0f} min when "
          f"the scorer is free; {a.priority} priority); about 0.5 GB until judged", flush=True)
    encode_on_box(run_dir, clips, a.frames, a.expect_minutes, a.priority)
    if a.encode_only:  # several builds coded while the scorer waits; `run` again scores
        return
    score(run_dir, a.priority)
    out = judge(run_dir, a.screen, a.allow_partial)
    out["minutes"] = (time.monotonic() - started) / 60
    print(f"{out['minutes']:.1f} min")
    if a.json:
        a.json.write_text(json.dumps(out, indent=1, default=float))
    # judged in full: the scores and the result stay, the streams go; a run with clips
    # missing keeps them, so `run` again scores what is left
    if not a.keep_streams and out["complete"]:
        shutil.rmtree(run_dir / "series" / localscreen.SERIES / "streams", ignore_errors=True)
        shutil.rmtree(run_dir / "bin", ignore_errors=True)
    (run_dir / OWNER).unlink(missing_ok=True)


def main(argv: list[str] | None = None) -> None:
    atexit.register(drop_own_tickets)
    for signum in (signal.SIGTERM, signal.SIGHUP, signal.SIGINT):
        signal.signal(signum, exit_on_signal)
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawTextHelpFormatter)
    sub = p.add_subparsers(dest="command", required=True)
    r = sub.add_parser("run", help="code, score and judge a change over the whole pool")
    r.add_argument("--codec", required=True)
    r.add_argument("--preset", required=True)
    r.add_argument("--param", action="append", default=[])
    r.add_argument("--base-param", action="append", default=[])
    r.add_argument("--binary", type=binary_arg, default=GATE_BUILD,
                   help="a binary, or a commit (binary_for.sh)")
    r.add_argument("--base-binary", type=binary_arg, help="a binary, or a commit (binary_for.sh)")
    r.add_argument("--frames", type=int, default=devscreen.SHORT)
    r.add_argument("--one-in", type=int, default=1, metavar="N",
                   help="code every Nth clip of the pool: to rank ideas in minutes, never a "
                        "result")
    r.add_argument("--confirm", action="store_true",
                   help="code dev-B, the confirmation set, instead of dev-A: to confirm a "
                        "settled choice, never to tune one")
    r.add_argument("--name")
    r.add_argument("--expect-minutes", type=int, default=12)
    r.add_argument("--priority", choices=sorted(PRIORITIES), default="research",
                   help="the scorer queue: landing candidates before research")
    r.add_argument("--keep-streams", action="store_true",
                   help="keep the streams after judging (default: scores and result only)")
    r.add_argument("--encode-only", action="store_true",
                   help="code on the box and stop (the same `run` again scores and judges)")
    j = sub.add_parser("judge", help="judge a run already coded and scored")
    j.add_argument("run_dir", type=Path)
    for q in (r, j):
        q.add_argument("--screen", action="append", default=[],
                       help="a screen result: its per-clip dJ against this run's")
        q.add_argument("--json", type=Path)
        q.add_argument("--allow-partial", action="store_true",
                       help="judge even with clips missing a figure (the first line says so)")
    a = p.parse_args(argv)
    if a.command == "run":
        run(a)
    else:
        out = judge(a.run_dir, a.screen, a.allow_partial)
        if a.json:
            a.json.write_text(json.dumps(out, indent=1, default=float))


if __name__ == "__main__":
    main()
