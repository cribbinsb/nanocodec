#!/usr/bin/env python3
"""The dev screen's local mode: an arm's encodes timed on this PC's quiet cores, checked by
instruction counts (owner, 2026-12-01: "Do you really need full [timing] of BOTH [benchmark
chips] if the change is in shared encode, not some specific SIMD? The intent is not to overfit
to our specific benchmark machines." Also: save cost).

    python3 tools/bench/devscreen.py screen --local ...   (python3 -m nceval.quick --local ...)
    tools/dev/host-timed.sh python3 tools/bench/localscreen.py encode RUN [--cpus 14,15]
    python3 tools/bench/localscreen.py instructions RUN [--workers 4] [--clips 3]
    python3 tools/bench/localscreen.py fastloop RUN [--workers 8]   (the fast loop's default)

The local screen is the paid screen's draw, plan, scoring and verdict with one series, `pc`, in
place of the two chips (devscreen.py `--local`). Quality does not depend on the machine: our
streams are bit-identical across ISAs (preset_identity over AVX2, AVX-512 and NEON), so the PC
codes the same streams the boxes would (the screens' score index then copies a stream's scores
when any screen scored it before). What this module adds is where the encodes run and how their
CPU is measured:

  - **Timed encodes (`encode`, inside `tools/dev/host-timed.sh`):** every job of the run, coded
    once, on the PC's reserved timing cores (CPUs 14 and 15 of `timing.slice`; their SMT
    siblings 30 and 31 hold only this harness's sampler, under the host timing lock, so one
    timing job runs at a time machine-wide). Each queue unit is one clip of the arm with base
    and candidate interleaved (A B, B A, ... over its rungs, as on the boxes), coded by
    box.py's own `encode_job` (V2 binary hash, V4/V9 input, V5 tmpfs residency, V7 wall over
    CPU and major faults, V8 confinement, V19 strip). A job that fails V7/V8 is coded again
    once at the end of its unit; a second failure keeps its stream for quality and leaves it
    out of the CPU ratio (`untimed`). Its time is CPU-seconds (user + system): the same
    figure, from the same encodes, the boxes give.
  - **Clips:** raw clips on disk in one shared store, CLIPS under ~/nanocodec-data/work
    (diskguard-checked; never /tmp, a RAM tmpfs shared with the agents: 2026-12-01, staged
    clips of killed screens filled its quota and every agent's shell failed), shared by every
    arm and process through leases (`Leases`: a shared flock per clip, as aws_cpu_ab's
    ClipLeases; the last holder removes the clip, and a killed holder's lock goes with it, so
    `sweep` removes what no live process holds: each screen's start and the janitor). The
    calling process stages each run's clips (`ClipStager`, outside the timing slice: a zstd
    beside a timed encode would share its core) at most PREFETCH ahead; the encoder reads
    them from the page cache (V5 checks they are wholly resident).
  - **Scratch:** under SCRATCH, one directory per process named by its PID, removed on exit
    (SIGTERM and SIGINT included) and by `sweep` once that process is gone.
  - **Instruction counts (`instructions`, beside the timing, on the general cores, niced):**
    the CPU's retired-instruction counter (`perf stat -e instructions:u`, native speed, run to
    run within about 0.05 %; owner, 2026-12-02: callgrind's ~40x slowdown put 23 processes on
    the PC) on a matched subset, the same jobs as the timed ones: the SUBSET_CLIPS clips of
    the run at the short window that sort first by the SHA-256 of their name (a draw nobody
    picks), each at its middle rung, base and candidate. Each count's stream is checked to be
    the timed encode's (determinism).
  - **Outliers:** after each unit, a rung whose base/candidate time ratio is more than
    OUTLIER_LOG from the unit's median pair is coded again, both sides, once (the boxes'
    timing references bracket a disturbed moment; the PC's cores have none).
  - **The fast loop by instructions (`fastloop`, `instruction_cpu`; owner, 2026-12-02: six
    agents' 12-clip fast loops queued 30+ min behind each other and the adoption screens on the
    two timing cores):** the fast loop ranks ideas and never adopts, so its CPU term needs no
    timing. Every job is coded once, untimed, under `perf stat -e instructions:u` (the CPU's
    retired-instruction counter, native speed, run to run within about 0.05 %); the clip's
    dCPU is the log ratio of its candidate's and base's instructions summed over its ladder.
    Count and stream come from the same process, so no stream cross-check is needed. It
    runs `--workers` encodes at once on the general cores (never a timing core or its sibling,
    never under the host timing lock), so fast loops run beside each other and beside the
    adoption screens' timing. An encode without a count leaves its clip without CPU (no
    verdict). Its rows say "CPU = instructions".
  - **The CPU term (`cpu_check`):** the verdict's dCPU is the timed encodes' (per clip, the log
    ratio of CPU-seconds over its ladder, as on the boxes). The instruction counts check it: on
    the matched subset, the median instruction ratio and the median time ratio of the same
    pairs must agree to AGREEMENT_PCT. When they do not, the change's CPU effect is memory-bound or
    microarchitecture-sensitive, or the timing was disturbed: the local screen gives no verdict
    and the paid both-chip screen decides (docs/PROCEDURES.md "Local screen").
"""

from __future__ import annotations

import argparse
import fcntl
import hashlib
import json
import math
import os
import shutil
import signal
import subprocess
import sys
import tempfile
import threading
import time
from contextlib import contextmanager
from pathlib import Path

HERE = Path(__file__).resolve().parent
REPO = HERE.parents[1]
sys.path.insert(0, str(HERE))
sys.path.insert(0, str(REPO / "eval"))
import box  # noqa: E402  (beside this file: the timing boxes' own encode and checks)
from nceval import diskguard  # noqa: E402
from nceval.codecs import Codec  # noqa: E402
from nceval.streamstrip import strip  # noqa: E402

#: The local series: one machine, this PC (Ryzen 9 5950X, AVX2).
SERIES = "pc"
#: The timing cores (docs/PROCEDURES.md "PC timing cores"): one encode at a time on each,
#: their SMT siblings left to this harness.
TIMING_CPUS = (14, 15)
HARNESS_CPUS = {30, 31}
HOST_TIMED = REPO / "tools" / "dev" / "host-timed.sh"
DATA = Path(os.environ.get("NC_DATA_ROOT", Path.home() / "nanocodec-data"))
#: The shared raw-clip store and the processes' scratch (module doc; retention: regenerable).
HOME = DATA / "work" / "localscreen"
CLIPS = HOME / "clips"
SCRATCH = HOME / "scratch"
#: Clips one run stages ahead of its encoder (each up to ~0.8 GB at 720p, 600 frames).
PREFETCH = 3
#: How often the encoder looks for its next clip, and how long it waits for one.
CLIP_POLL_S = 0.2
CLIP_WAIT_S = 1800
#: The stager's mark in the clip directory when it cannot stage: the encoder stops at once.
STAGING_FAILED = "STAGING_FAILED"
#: The instruction-count subset: clips per run (a stage), counted encodes at once, their
#: niceness (the PC stays usable: general cores only, below interactive work).
SUBSET_CLIPS = 3
INSTRUCTION_WORKERS = 4
#: The instruction fast loop's encodes at once: the general cores stay shared with the agents
#: and other screens' counts.
FAST_LOOP_WORKERS = 8
#: Never used by anything but the timed encodes: the timing cores and their SMT siblings.
RESERVED_CPUS = frozenset(TIMING_CPUS) | frozenset(HARNESS_CPUS)
#: The instruction fast loop's record of an encode coded for quality only.
FAST_LOOP_UNTIMED = "fast loop: not timed; CPU = instructions (perf, user space)"
#: The record of an encode coded for quality alone (`fastloop --no-count`).
QUALITY_ONLY = "quality only: not timed, not counted"
#: The hardware counter the instruction fast loop reads: user-space instructions retired.
PERF_EVENT = "instructions:u"
NICE = 10
INSTRUCTIONS = "instructions.jsonl"
#: The largest gap, in percentage points, between the subset's time and instruction changes
#: that still counts as agreement. Quiet-core CPU time of one encode moves about 0.5-1 % run to
#: run (docs/PROCEDURES.md "Instructions are exact run to run ... wall time ~1 % noise"), so
#: the ratio of three paired encodes moves well under a point; a larger gap is the encoder's
#: memory or branch behaviour changing, which the paid chips must judge (2026-12-01: VVC AMVR
#: at medium counted +3.1 % in callgrind but timed +6.7 % on both chips; callgrind and perf
#: count the same user-space instructions, 11.57 and 11.51 G for one H.264 encode).
AGREEMENT_PCT = 2.0
#: A rung's pair whose time ratio is further than this (log) from its unit's median pair is
#: coded again, both sides, once (validation, 2026-12-01: one base encode of 150 frames took
#: 3.46 s where its candidate and every other pair of the clip ran near 2.7 s, -23 %, while
#: callgrind counted +1.6 %; the boxes' references bracket such moments, the PC's cores do not).
OUTLIER_LOG = 0.08
#: The local screen's verdict when the CPU check fails: no adoption, the paid screen decides.
PAID_REQUIRED = "NO VERDICT (paid screen required)"
CAND_SUFFIX = "~cand"
DONE_MARK = "POOL_DONE"  # devpool.DONE_MARK: the screen's "this series is coded" marker
#: Memory caps (owner, 2026-11-23: every local job in a capped scope).
ENCODE_MEMORY = "8G"
INSTRUCTION_MEMORY = "8G"


def series_dir(run: Path) -> Path:
    return run / "series" / SERIES


def read_records(path: Path) -> list[dict]:
    if not path.exists():
        return []
    out = []
    for line in path.read_text().splitlines():
        try:
            out.append(json.loads(line))
        except ValueError:
            continue  # a line cut short by a killed process
    return out


def jobs_of(run: Path) -> list[dict]:
    return json.loads((run / "jobs.json").read_text())


def timed_ids(run: Path) -> set[str]:
    """Jobs coded with a valid time (a stream and no `untimed` mark)."""
    return {r["id"] for r in read_records(series_dir(run) / "encodes.jsonl")
            if "stream_sha256" in r and not r.get("untimed")}


def pending_units(run: Path) -> list[tuple[str, list[dict]]]:
    """[(clip, its jobs in unit order)] still to code, in the run's order: the encoder and the
    clip stager walk the same list."""
    done = timed_ids(run)
    units: dict[str, list[dict]] = {}
    for job in jobs_of(run):
        units.setdefault(job["unit"], []).append(job)
    return [(clip, sorted(jobs, key=lambda j: j["unit_order"])) for clip, jobs in units.items()
            if any(j["id"] not in done for j in jobs)]


def decompress(source: Path, target: Path) -> None:
    """`source` (.yuv.zst) as raw I420 at `target`, renamed into place when whole."""
    part = target.with_name(target.name + ".part")
    # through stdin: zstd ignores a symbolic link given by name (a run's clips are links)
    with open(source, "rb") as given, open(part, "wb") as out:
        subprocess.run(["nice", "-n", str(NICE), "zstd", "-q", "-dc"], stdin=given, stdout=out,
                       check=True)
    part.rename(target)


def raw_clip(clip: str) -> Path:
    return CLIPS / f"{clip}.yuv"


def lock_lease(clip: str):
    """A shared lock on the clip's lease file, the one its path still names (a holder that
    removed it meanwhile would otherwise leave us a lock on an unlinked inode)."""
    lease = CLIPS / f"{clip}.lease"
    while True:
        handle = lease.open("a")
        fcntl.flock(handle, fcntl.LOCK_SH)
        try:
            current = os.stat(lease).st_ino
        except FileNotFoundError:
            current = None
        if current == os.fstat(handle.fileno()).st_ino:
            return handle
        handle.close()


def drop(clip: str, handle) -> bool:
    """Close our lease; when no other process holds one, remove the lease and the clip (the
    lease first, under the exclusive lock, so a new taker makes a fresh one)."""
    try:
        fcntl.flock(handle, fcntl.LOCK_EX | fcntl.LOCK_NB)
    except BlockingIOError:
        handle.close()
        return False
    (CLIPS / f"{clip}.lease").unlink(missing_ok=True)
    raw_clip(clip).unlink(missing_ok=True)
    handle.close()
    return True


class Leases:
    """This process's leases on shared raw clips (module doc)."""

    def __init__(self) -> None:
        self.held: dict[str, object] = {}

    def __enter__(self) -> "Leases":
        return self

    def __exit__(self, *_exc) -> None:
        for clip in list(self.held):
            self.release(clip)

    def take(self, clip: str, source: Path | None = None) -> Path:
        """The clip's lease; with `source` the clip is made (once, whoever comes first)."""
        CLIPS.mkdir(parents=True, exist_ok=True)
        if clip not in self.held:
            self.held[clip] = lock_lease(clip)
        raw = raw_clip(clip)
        if source is not None and not raw.exists():
            with open(CLIPS / f"{clip}.make", "a") as make:
                fcntl.flock(make, fcntl.LOCK_EX)
                if not raw.exists():
                    diskguard.check_disk(HOME)
                    decompress(source, raw)
        return raw

    def release(self, clip: str) -> None:
        handle = self.held.pop(clip, None)
        if handle is not None:
            drop(clip, handle)


def pid_alive(pid: int) -> bool:
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        return False
    except PermissionError:
        return True
    return True


def sweep() -> int:
    """Remove what no live process holds: clips without a held lease, partial clips nobody is
    making, scratch of processes that are gone. Returns the bytes freed."""
    freed = 0
    if CLIPS.is_dir():
        for lease in sorted(CLIPS.glob("*.lease")):
            clip = lease.name.removesuffix(".lease")
            handle = lease.open("a")
            size = raw_clip(clip).stat().st_size if raw_clip(clip).exists() else 0
            if drop(clip, handle):
                freed += size
        for path in sorted(CLIPS.glob("*.yuv")):  # a clip whose lease is gone is abandoned
            if not (CLIPS / f"{path.stem}.lease").exists():
                freed += path.stat().st_size
                path.unlink(missing_ok=True)
        for part in sorted(CLIPS.glob("*.yuv.part")):
            with open(CLIPS / f"{part.name.removesuffix('.yuv.part')}.make", "a") as make:
                try:
                    fcntl.flock(make, fcntl.LOCK_EX | fcntl.LOCK_NB)
                except BlockingIOError:
                    continue  # being made
                freed += part.stat().st_size
                part.unlink(missing_ok=True)
        for make in sorted(CLIPS.glob("*.make")):  # an idle clip's make lock
            clip = make.name.removesuffix(".make")
            if (CLIPS / f"{clip}.lease").exists():
                continue
            with open(make, "a") as handle:
                try:
                    fcntl.flock(handle, fcntl.LOCK_EX | fcntl.LOCK_NB)
                except BlockingIOError:
                    continue
                make.unlink(missing_ok=True)
    if SCRATCH.is_dir():
        for path in sorted(SCRATCH.iterdir()):
            pid = path.name.split("-", 1)[0]
            if pid.isdigit() and not pid_alive(int(pid)):
                freed += sum(f.stat().st_size for f in path.rglob("*") if f.is_file())
                shutil.rmtree(path, ignore_errors=True)
    return freed


@contextmanager
def scratch_dir(what: str):
    """This process's scratch under SCRATCH (named by its PID for `sweep`), removed on exit."""
    SCRATCH.mkdir(parents=True, exist_ok=True)
    diskguard.check_disk(HOME)
    path = Path(tempfile.mkdtemp(prefix=f"{os.getpid()}-{what}-", dir=SCRATCH))
    try:
        yield path
    finally:
        shutil.rmtree(path, ignore_errors=True)


def staging_failed(run: Path) -> Path:
    """The stager's mark when it cannot stage: the encoder stops at once."""
    return series_dir(run) / STAGING_FAILED


def unit_recorded(run: Path, jobs: list[dict]) -> bool:
    """Whether every job of a unit has a record (coded, untimed or refused)."""
    seen = {r.get("id") for r in read_records(series_dir(run) / "encodes.jsonl")}
    return all(j["id"] in seen for j in jobs)


class ClipStager:
    """Stages the encoder's clips ahead of it, in the calling process (outside the timing
    slice): at most PREFETCH leased at once, each released once its unit is recorded."""

    def __init__(self, run: Path) -> None:
        self.run = run
        self.stop = threading.Event()
        self.failure: str | None = None
        self.leases = Leases()
        self.thread = threading.Thread(target=self.loop, daemon=True)

    def __enter__(self) -> "ClipStager":
        staging_failed(self.run).unlink(missing_ok=True)
        self.thread.start()
        return self

    def __exit__(self, *_exc) -> None:
        self.stop.set()
        self.thread.join()
        self.leases.__exit__()

    def release_done(self, units: dict[str, list[dict]]) -> None:
        for clip in [c for c in self.leases.held if unit_recorded(self.run, units[c])]:
            self.leases.release(clip)

    def loop(self) -> None:
        units = dict(pending_units(self.run))
        try:
            for clip in units:
                while len(self.leases.held) >= PREFETCH:
                    self.release_done(units)
                    if self.stop.wait(CLIP_POLL_S):
                        return
                if self.stop.is_set():
                    return
                self.leases.take(clip, self.run / "stage" / "clips" / f"{clip}.yuv.zst")
            while self.leases.held and not self.stop.wait(CLIP_POLL_S):
                self.release_done(units)
        except (OSError, subprocess.CalledProcessError, diskguard.DiskBudgetExceeded) as why:
            self.failure = f"staging clips: {why}"
            staging_failed(self.run).write_text(self.failure + "\n")


def encode_command(run: Path, cpus: tuple[int, ...]) -> list[str]:
    """The timed encodes: under the host timing lock, in timing.slice, memory-capped."""
    return [str(HOST_TIMED), sys.executable, str(HERE / "localscreen.py"), "encode", str(run),
            "--cpus", ",".join(map(str, cpus))]


def instructions_command(run: Path, workers: int, clips: int) -> list[str]:
    return ["systemd-run", "--user", "--scope", "--quiet", "-p", f"MemoryMax={INSTRUCTION_MEMORY}",
            sys.executable, str(HERE / "localscreen.py"), "instructions", str(run),
            "--workers", str(workers), "--clips", str(clips)]


# --- the timed encodes (inside host-timed.sh) ----------------------------------------------

def bin_dir(jobs: list[dict], where: Path) -> Path:
    """Links named as the jobs' argv names them (`{BIN}/nanocodec-<commit>`) to their builds."""
    where.mkdir(parents=True, exist_ok=True)
    for job in jobs:
        link = where / Path(job["argv"][0]).name
        if not link.exists():
            link.symlink_to(Path(job["binary_source"]).resolve())
            Path(job["binary_source"]).read_bytes()  # in the page cache: no major fault (V7)
    return where


class Encoder:
    """The run's timed encodes on `cpus`, one unit (clip) per CPU at a time."""

    def __init__(self, run: Path, cpus: tuple[int, ...], scratch: Path) -> None:
        self.run, self.cpus, self.scratch = run, cpus, scratch
        self.base = series_dir(run)
        (self.base / "streams").mkdir(parents=True, exist_ok=True)
        self.box = {"clips": CLIPS, "streams": self.base / "streams",
                    "bin": bin_dir(jobs_of(run), scratch / "bin"), "cfg": scratch,
                    "series": SERIES, "tmpfs": False}
        self.leases = Leases()
        self.lock = threading.Lock()
        self.units = pending_units(run)
        self.quarantined: list[str] = []

    def write(self, rec: dict) -> None:
        with self.lock, open(self.base / "encodes.jsonl", "a") as out:
            out.write(json.dumps(rec) + "\n")

    def next_unit(self) -> tuple[str, list[dict]] | None:
        with self.lock:
            return self.units.pop(0) if self.units else None

    def wait_clip(self, clip: str) -> Path:
        """The clip, leased, once the stager has made it (never decompressed here, on the
        timing slice)."""
        with self.lock:
            path = self.leases.take(clip)
        deadline = time.monotonic() + CLIP_WAIT_S
        while not path.exists():
            if staging_failed(self.run).exists():
                raise box.Refusal(f"{clip}: the clip stager failed")
            if time.monotonic() > deadline:
                raise box.Refusal(f"{clip}: not staged within {CLIP_WAIT_S} s")
            time.sleep(CLIP_POLL_S)
        return path

    def one(self, job: dict, cpu: int, own: dict, checked: bool = True) -> dict:
        return box.encode_job(job, cpu, None, own, self.base, checked=checked)

    def slot(self, cpu: int) -> None:
        own = {**self.box, "scratch": self.scratch / str(cpu)}
        own["scratch"].mkdir(parents=True, exist_ok=True)
        done = timed_ids(self.run)
        while (unit := self.next_unit()) is not None:
            clip, jobs = unit
            self.wait_clip(clip)
            again: list[tuple[dict, str]] = []
            for job in jobs:
                if job["id"] in done:
                    continue
                try:
                    self.write(self.one(job, cpu, own))
                except box.Refusal as why:  # TimingRefusal and JobFailure: once more, below
                    if not isinstance(why, (box.TimingRefusal, box.JobFailure)):
                        raise
                    again.append((job, str(why)))
            for job, first in again:
                self.retry(job, first, cpu, own)
            for job in self.outliers(jobs):
                self.retime(job, cpu, own)
            with self.lock:
                self.leases.release(clip)
            print(f"{clip}: {len(jobs)} encodes on CPU {cpu}", flush=True)

    def outliers(self, jobs: list[dict]) -> list[dict]:
        """The unit's jobs in pairs (base and candidate at one rung) whose time ratio is more
        than OUTLIER_LOG from the unit's median pair ratio, in A B order."""
        timed = {r["id"]: r["cpu_s"] for r in read_records(self.base / "encodes.jsonl")
                 if r.get("id") in {j["id"] for j in jobs} and "cpu_s" in r
                 and not r.get("untimed")}
        pairs: dict[int, list[dict]] = {}
        for job in jobs:
            pairs.setdefault(job["rung"], []).append(job)
        ratios = {}
        for rung, pair in pairs.items():
            if len(pair) == 2 and all(j["id"] in timed for j in pair):
                base, cand = sorted(pair, key=lambda j: j["family"].endswith(CAND_SUFFIX))
                ratios[rung] = math.log(timed[cand["id"]] / timed[base["id"]])
        if len(ratios) < 3:  # too few pairs to call one an outlier
            return []
        middle = sorted(ratios.values())[len(ratios) // 2]
        return [j for rung, r in ratios.items() if abs(r - middle) > OUTLIER_LOG
                for j in pairs[rung]]

    def retime(self, job: dict, cpu: int, own: dict) -> None:
        """An outlier pair's job coded again; its new record replaces the old (the report's
        loader keeps an id's last record)."""
        try:
            self.write({**self.one(job, cpu, own), "retimed": True})
        except (box.TimingRefusal, box.JobFailure) as why:
            print(f"{job['id']}: re-timing refused ({why}); the first time stands", flush=True)

    def retry(self, job: dict, first: str, cpu: int, own: dict) -> None:
        """A job's second attempt; a second timing refusal keeps the stream, untimed."""
        try:
            self.write(self.one(job, cpu, own))
            return
        except box.TimingRefusal as why:
            rec = self.one(job, cpu, own, checked=False)
            # the report's field for a point whose stream counts but whose time does not
            self.write({**rec, "untimed": True, "untimed_reason": f"{first}; {why}"})
        except box.JobFailure as why:
            self.write({"id": job["id"], "refused": f"{first}; {why}"})
            with self.lock:
                self.quarantined.append(job["id"])

    def run_all(self) -> None:
        failures: list[BaseException] = []

        def guarded(cpu: int) -> None:
            try:
                self.slot(cpu)
            except BaseException as why:  # noqa: BLE001 (re-raised below, after the others)
                failures.append(why)
                with self.lock:
                    self.units.clear()
        # daemon threads: a SIGTERM's exit (main) is not held up by an encode in progress
        threads = [threading.Thread(target=guarded, args=(c,), daemon=True) for c in self.cpus]
        try:
            for t in threads:
                t.start()
            for t in threads:
                t.join()
        finally:
            with self.lock:
                self.leases.__exit__()
        if failures:
            raise failures[0]
        (self.base / DONE_MARK).write_text(json.dumps({"quarantined": self.quarantined}) + "\n")


def encode(run: Path, cpus: tuple[int, ...]) -> None:
    allowed = os.sched_getaffinity(0)
    if not set(cpus) <= allowed:
        raise SystemExit(f"CPUs {cpus} are not this process's ({sorted(allowed)}): run it "
                         f"under {HOST_TIMED}")
    harness = (HARNESS_CPUS & allowed) - set(cpus)
    if harness:  # the sampler and this harness off the timing CPUs themselves
        os.sched_setaffinity(0, harness)
    with scratch_dir("encode") as scratch:
        Encoder(run, cpus, scratch).run_all()


# --- the instruction counts ----------------------------------------------------------------

def middle_pairs(jobs: list[dict], clips: list[str]) -> list[tuple[dict, dict]]:
    """(base job, candidate job) at the middle rung of each of `clips`."""
    by_id = {j["id"]: j for j in jobs}
    pairs = []
    for clip in clips:
        bases = sorted((j for j in jobs if j["input"] == clip
                        and not j["family"].endswith(CAND_SUFFIX)), key=lambda j: j["rung"])
        base = bases[len(bases) // 2]
        cand_id = base["id"].replace(base["family"], base["family"] + CAND_SUFFIX, 1)
        pairs.append((base, by_id[cand_id]))
    return pairs


def subset_pairs(jobs: list[dict], clips: int) -> list[tuple[dict, dict]]:
    """The matched subset (module doc): the middle-rung pairs of the `clips` short-window clips
    first by the SHA-256 of their name."""
    short = sorted({j["input"] for j in jobs if j["frames"] == min(j["windows"])},
                   key=lambda c: hashlib.sha256(c.encode()).hexdigest())[:clips]
    return middle_pairs(jobs, short)


def count_instructions(job: dict, clip: Path, work: Path) -> dict:
    """One native run of the job under `perf_command`: its instruction count and its stream's
    SHA-256 (after the same strip as the timed encode's, V19)."""
    work.mkdir(parents=True, exist_ok=True)
    stream = work / f"stream{Codec(job['codec']).bitstream_suffix}"
    paths = {"BIN": Path(job["binary_source"]).parent, "INPUT": clip, "OUTPUT": stream,
             "CFG": work}
    argv = box.concrete({**job, "argv": [job["binary_source"], *job["argv"][1:]]}, paths)
    counted = work / "perf.csv"
    done = subprocess.run(["nice", "-n", str(NICE), *perf_command(counted), *argv],
                          cwd=work, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, text=True)
    if done.returncode:
        raise RuntimeError(f"{job['id']}: exit {done.returncode}: {done.stderr[-300:]}")
    strip(stream, Codec(job["codec"]))
    rec = {"id": job["id"], "instructions": read_perf(counted),
           "stream_sha256": box.sha256(stream)}
    shutil.rmtree(work)
    return rec


def away_from_timing(cpus: tuple[int, ...] = TIMING_CPUS) -> set[int]:
    """This process's CPUs that share no L3 with a timing CPU (the 5950X's other CCD)."""
    near: set[int] = set()
    for cpu in cpus:
        shared = Path(f"/sys/devices/system/cpu/cpu{cpu}/cache/index3/shared_cpu_list")
        if shared.exists():
            near |= set(box.pinning.cpus(shared.read_text().strip()))
    return (os.sched_getaffinity(0) - near) or os.sched_getaffinity(0)


def instructions(run: Path, workers: int, clips: int) -> None:
    """The subset's counts, appended to the series' INSTRUCTIONS (a count already there is not
    taken again). The counted encodes run on the CCD away from the timing cores, never on a
    RESERVED_CPUS one: validation (2026-12-01) saw quiet-core pair ratios spread 3 % (median)
    while eight callgrind processes ran beside them on the shared L3 and memory, 0.7 % once
    they had finished."""
    os.sched_setaffinity(0, (away_from_timing() - RESERVED_CPUS) or away_from_timing())
    out = series_dir(run) / INSTRUCTIONS
    out.parent.mkdir(parents=True, exist_ok=True)
    have = {r["id"] for r in read_records(out) if "instructions" in r}
    todo = [j for pair in subset_pairs(jobs_of(run), clips) for j in pair if j["id"] not in have]
    if not todo:
        return
    lock = threading.Lock()
    failures: list[BaseException] = []
    with scratch_dir("instructions") as scratch, Leases() as leases:
        clip_paths = {c: leases.take(c, run / "stage" / "clips" / f"{c}.yuv.zst")
                      for c in sorted({j["input"] for j in todo})}  # one shared copy each
        queue = list(range(len(todo)))

        def worker() -> None:
            while True:
                with lock:
                    if not queue or failures:
                        return
                    index = queue.pop(0)
                job = todo[index]
                try:
                    rec = count_instructions(job, clip_paths[job["input"]], scratch / str(index))
                except BaseException as why:  # noqa: BLE001 (re-raised below)
                    failures.append(why)
                    return
                with lock, open(out, "a") as f:
                    f.write(json.dumps(rec) + "\n")
                print(f"{job['id']}: {rec['instructions']:,} instructions", flush=True)
        # daemon threads: a SIGTERM's exit (main) runs the cleanup without waiting for them
        threads = [threading.Thread(target=worker, daemon=True) for _ in range(workers)]
        for t in threads:
            t.start()
        for t in threads:
            t.join()
    if failures:
        raise failures[0]


# --- the fast loop by instructions ---------------------------------------------------------

def fast_loop_cpus(workers: int) -> list[int]:
    """The instruction fast loop's CPUs: this process's, away from the timing cores' L3, never a
    RESERVED_CPUS one, at most `workers` of them."""
    free = sorted(away_from_timing() - RESERVED_CPUS) or \
        sorted(os.sched_getaffinity(0) - RESERVED_CPUS)
    if not free:
        raise SystemExit("no CPU outside the timing cores for the instruction fast loop")
    return free[:max(1, workers)]


def fastloop_command(run: Path, workers: int) -> list[str]:
    """The instruction fast loop: memory-capped, never under the host timing lock."""
    return ["systemd-run", "--user", "--scope", "--quiet", "-p", f"MemoryMax={ENCODE_MEMORY}",
            sys.executable, str(HERE / "localscreen.py"), "fastloop", str(run),
            "--workers", str(workers)]


class ClipUse:
    """Each clip leased on its first task and released after its last (one copy on disk per
    clip in use, shared with other processes through `Leases`)."""

    def __init__(self, run: Path, jobs: list[dict]) -> None:
        self.run, self.leases, self.lock = run, Leases(), threading.Lock()
        self.left: dict[str, int] = {}
        for job in jobs:
            self.left[job["input"]] = self.left.get(job["input"], 0) + 1

    def take(self, clip: str) -> Path:
        with self.lock:  # one maker per clip; the others wait for it here
            return self.leases.take(clip, self.run / "stage" / "clips" / f"{clip}.yuv.zst")

    def done(self, clip: str) -> None:
        with self.lock:
            self.left[clip] -= 1
            if not self.left[clip]:
                self.leases.release(clip)

    def close(self) -> None:
        with self.lock:
            self.leases.__exit__()


def perf_command(out: Path) -> list[str]:
    """The wrapper that counts an encode's user-space instructions retired (the CPU's own
    counter, at native speed; run to run within about 0.05 %, 2026-12-02) into `out`. The
    system's perf, without the caller's library path: the screens' scoring imports put the
    conda env's lib first, and perf then failed on its libexpat (2026-12-02); the encoders are
    self-contained Rust binaries and need none."""
    return ["env", "-u", "LD_LIBRARY_PATH", "-u", "LD_PRELOAD", "perf", "stat", "-x", ",",
            "-e", PERF_EVENT, "-o", str(out), "--"]


def read_perf(out: Path) -> int:
    """The count `perf_command` wrote; a counter that did not count is refused."""
    for line in out.read_text().splitlines():
        fields = line.split(",")
        if len(fields) > 2 and fields[2] == PERF_EVENT:
            if not fields[0].isdigit():
                raise box.JobFailure(f"perf: {PERF_EVENT} {fields[0]}")
            return int(fields[0])
    raise box.JobFailure(f"perf wrote no {PERF_EVENT} count")


def check_perf() -> None:
    """The counter works here (kernel.perf_event_paranoid at most 2), before any encode."""
    with tempfile.NamedTemporaryFile(dir=SCRATCH, prefix=f"{os.getpid()}-perf-") as out:
        done = subprocess.run([*perf_command(Path(out.name)), "true"], capture_output=True,
                              text=True)
        if done.returncode:
            raise SystemExit(f"perf stat cannot count {PERF_EVENT} here: {done.stderr[-300:]}")
        read_perf(Path(out.name))


def fast_loop(run: Path, workers: int, count: bool = True) -> None:
    """The instruction fast loop's run (module doc): every job not yet coded, coded untimed
    under `perf stat` on `fast_loop_cpus`, one encode per CPU at a time. Without `count`
    (`--no-count`: a machine where perf may not count, the build box) the encodes carry no
    CPU figure: quality only (`tools/dev/pool_ab.py`)."""
    cpus = fast_loop_cpus(workers)
    os.sched_setaffinity(0, set(cpus))
    base = series_dir(run)
    (base / "streams").mkdir(parents=True, exist_ok=True)
    SCRATCH.mkdir(parents=True, exist_ok=True)
    if count:
        check_perf()
    done_field = "instructions" if count else "stream_sha256"
    coded = {r["id"] for r in read_records(base / "encodes.jsonl") if done_field in r}
    tasks = [j for j in jobs_of(run) if j["id"] not in coded]
    print(f"instruction fast loop: {len(tasks)} untimed encodes counted by perf on CPUs {cpus}",
          flush=True)
    lock = threading.Lock()
    failures: list[BaseException] = []
    with scratch_dir("fastloop") as scratch:
        clips = ClipUse(run, tasks)
        own = {"clips": CLIPS, "streams": base / "streams",
               "bin": bin_dir(jobs_of(run), scratch / "bin"), "cfg": scratch, "series": SERIES,
               "tmpfs": False}

        def append(rec: dict) -> None:
            with lock, open(base / "encodes.jsonl", "a") as out:
                out.write(json.dumps(rec) + "\n")

        def one(job: dict, cpu: int) -> None:
            clips.take(job["input"])
            work = scratch / str(cpu)
            work.mkdir(parents=True, exist_ok=True)
            counted = work / "perf.csv"
            try:
                rec = box.encode_job(job, cpu, None, {**own, "scratch": work}, base,
                                     checked=False,
                                     wrap=perf_command(counted) if count else None)
                counts = {"instructions": read_perf(counted)} if count else {}
                append({**rec, **counts, "untimed": True,
                        "untimed_reason": FAST_LOOP_UNTIMED if count else QUALITY_ONLY})
            except box.JobFailure as why:
                append({"id": job["id"], "refused": str(why)})
            finally:
                clips.done(job["input"])

        def worker(cpu: int) -> None:
            while True:
                with lock:
                    if not tasks or failures:
                        return
                    job = tasks.pop(0)
                try:
                    one(job, cpu)
                except BaseException as why:  # noqa: BLE001 (re-raised below)
                    failures.append(why)
                    return
        # daemon threads: a SIGTERM's exit (main) runs the cleanup without waiting for them
        threads = [threading.Thread(target=worker, args=(c,), daemon=True) for c in cpus]
        try:
            for t in threads:
                t.start()
            for t in threads:
                t.join()
        finally:
            clips.close()
    if failures:
        raise failures[0]
    (base / DONE_MARK).write_text(json.dumps({"quarantined": []}) + "\n")


def instruction_cpu(run: Path, points: dict[str, dict]) -> dict[str, float | str]:
    """{clip: log(candidate instructions / base instructions) summed over its ladder, or why
    not}: the instruction fast loop's CPU term. `points`: the series' {job id: point}. Every
    planned encode needs its count, else its clip has no figure (no verdict): the counts are
    exact enough that nothing is left out for noise, as a timed rung may be."""
    sums: dict[str, list[int]] = {}
    lacking: dict[str, list[str]] = {}
    for job in jobs_of(run):
        point = points.get(job["id"]) or {}
        if "instructions" not in point:
            lacking.setdefault(job["input"], []).append(job["id"])
            continue
        side = sums.setdefault(job["input"], [0, 0])
        side[job["family"].endswith(CAND_SUFFIX)] += point["instructions"]
    out: dict[str, float | str] = {}
    for clip in sorted(set(sums) | set(lacking)):
        if clip in lacking:
            out[clip] = f"{len(lacking[clip])} encodes without an instruction count"
        else:
            out[clip] = math.log(sums[clip][1] / sums[clip][0])
    return out


# --- the CPU check -------------------------------------------------------------------------

def pct(log_ratio: float) -> float:
    return 100 * math.expm1(log_ratio)


def median(values: list[float]) -> float:
    ordered = sorted(values)
    half = len(ordered) // 2
    return ordered[half] if len(ordered) % 2 else (ordered[half - 1] + ordered[half]) / 2


def cpu_check(runs: list[Path], points: dict[str, dict], clips: int = SUBSET_CLIPS) -> dict:
    """The matched subset over the arm's `runs` (its stages): the instruction and time changes
    of the same jobs, whether they agree (module doc), and whether each count's stream is the
    timed encode's. `points`: the series' {job id: point} (devscreen.load_points)."""
    counts = {r["id"]: r for run in runs for r in read_records(series_dir(run) / INSTRUCTIONS)
              if "instructions" in r}
    pairs, mismatched = [], []
    for run in runs:
        for base, cand in subset_pairs(jobs_of(run), clips):
            sides = [(counts.get(j["id"]), points.get(j["id"])) for j in (base, cand)]
            if any(c is None or p is None or p.get("untimed") for c, p in sides):
                continue
            mismatched += [j["id"] for j, (c, p) in zip((base, cand), sides)
                           if c["stream_sha256"] != p["stream_sha256"]]
            pairs.append(sides)
    if not pairs:
        return {"pairs": 0, "agrees": False, "reason": "no instruction count matched a timed "
                                                       "encode"}
    # medians of the pairs' ratios: one disturbed encode moves a sum (module doc, OUTLIER_LOG)
    instr = median([math.log(c[1][0]["instructions"] / c[0][0]["instructions"]) for c in pairs])
    timed = median([math.log(c[1][1]["cpu_s"] / c[0][1]["cpu_s"]) for c in pairs])
    gap = pct(timed) - pct(instr)
    agrees = abs(gap) <= AGREEMENT_PCT and not mismatched
    reason = (f"subset of {len(pairs)} pairs: time {pct(timed):+.2f} %, instructions "
              f"{pct(instr):+.2f} %, gap {gap:+.2f} points "
              + ("(agree)" if abs(gap) <= AGREEMENT_PCT else
                 f"(over {AGREEMENT_PCT:g}: memory-bound or disturbed timing, paid screen)")
              + (f"; {len(mismatched)} streams differ from the timed encode's" if mismatched
                 else ""))
    return {"pairs": len(pairs), "dtime_pct": pct(timed), "dinstr_pct": pct(instr), "gap": gap,
            "agrees": agrees, "streams_mismatched": mismatched, "reason": reason}


def main() -> None:
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    sub = ap.add_subparsers(dest="step", required=True)
    e = sub.add_parser("encode", help="the run's timed encodes (inside host-timed.sh)")
    e.add_argument("run", type=Path)
    e.add_argument("--cpus", default=",".join(map(str, TIMING_CPUS)))
    i = sub.add_parser("instructions", help="the matched subset's perf instruction counts")
    i.add_argument("run", type=Path)
    i.add_argument("--workers", type=int, default=INSTRUCTION_WORKERS)
    i.add_argument("--clips", type=int, default=SUBSET_CLIPS)
    f = sub.add_parser("fastloop", help="the instruction fast loop: counts and untimed encodes")
    f.add_argument("run", type=Path)
    f.add_argument("--workers", type=int, default=FAST_LOOP_WORKERS)
    f.add_argument("--no-count", action="store_true",
                   help="no instruction counts (quality only: a machine where perf cannot count)")
    a = ap.parse_args()
    # SIGTERM (a stopped scope or unit) exits through the `finally`s: scratch and leases go
    signal.signal(signal.SIGTERM, lambda signum, _frame: sys.exit(128 + signum))
    if a.step == "encode":
        encode(a.run, tuple(int(c) for c in a.cpus.split(",")))
    elif a.step == "fastloop":
        fast_loop(a.run, a.workers, count=not a.no_count)
    else:
        instructions(a.run, a.workers, a.clips)


if __name__ == "__main__":
    main()
