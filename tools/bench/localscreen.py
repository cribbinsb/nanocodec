#!/usr/bin/env python3
"""The dev screen's local mode: an arm's encodes timed on this PC's quiet cores, checked by
instruction counts (owner, 2026-12-01: "Do you really need full [timing] of BOTH [benchmark
chips] if the change is in shared encode, not some specific SIMD? The intent is not to overfit
to our specific benchmark machines." Also: save cost).

    python3 tools/bench/devscreen.py screen --local ...   (python3 -m nceval.quick --local ...)
    tools/dev/host-timed.sh python3 tools/bench/localscreen.py encode RUN [--cpus 14,15]
    python3 tools/bench/localscreen.py instructions RUN [--workers 4] [--clips 3]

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
  - **Clips:** decompressed to tmpfs by `ClipStager` in the calling process, outside the
    timing slice (a zstd beside a timed encode would share its core), at most PREFETCH clips
    ahead; the encoder deletes each when its unit is done.
  - **Instruction counts (`instructions`, beside the timing, on the general cores, niced):**
    callgrind on a matched subset, the same jobs as the timed ones: the SUBSET_CLIPS clips of
    the run at the short window that sort first by the SHA-256 of their name (a draw nobody
    picks), each at its middle rung, base and candidate. Each count's stream is checked to be
    the timed encode's (determinism).
  - **Outliers:** after each unit, a rung whose base/candidate time ratio is more than
    OUTLIER_LOG from the unit's median pair is coded again, both sides, once (the boxes'
    timing references bracket a disturbed moment; the PC's cores have none).
  - **The CPU term (`cpu_check`):** the verdict's dCPU is the timed encodes' (per clip, the log
    ratio of CPU-seconds over its ladder, as on the boxes). The instruction counts check it: on
    the matched subset, the median instruction ratio and the median time ratio of the same
    pairs must agree to AGREEMENT_PCT. When they do not, the change's CPU effect is memory-bound or
    microarchitecture-sensitive, or the timing was disturbed: the local screen gives no verdict
    and the paid both-chip screen decides (docs/PROCEDURES.md "Local screen").
"""

from __future__ import annotations

import argparse
import hashlib
import json
import math
import os
import re
import shutil
import subprocess
import sys
import threading
import time
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

HERE = Path(__file__).resolve().parent
REPO = HERE.parents[1]
sys.path.insert(0, str(HERE))
sys.path.insert(0, str(REPO / "eval"))
import box  # noqa: E402  (beside this file: the timing boxes' own encode and checks)
from nceval import tempdirs  # noqa: E402
from nceval.codecs import Codec  # noqa: E402
from nceval.streamstrip import strip  # noqa: E402

#: The local series: one machine, this PC (Ryzen 9 5950X, AVX2).
SERIES = "pc"
#: The timing cores (docs/PROCEDURES.md "PC timing cores"): one encode at a time on each,
#: their SMT siblings left to this harness.
TIMING_CPUS = (14, 15)
HARNESS_CPUS = {30, 31}
HOST_TIMED = REPO / "tools" / "dev" / "host-timed.sh"
#: Clips decompressed ahead of the encoder (each up to ~0.8 GB of tmpfs at 720p, 600 frames).
PREFETCH = 4
#: How often the encoder looks for its next clip, and how long it waits for one.
CLIP_POLL_S = 0.2
CLIP_WAIT_S = 1800
#: The stager's mark in the clip directory when it cannot stage: the encoder stops at once.
STAGING_FAILED = "STAGING_FAILED"
#: The instruction-count subset: clips per run (a stage), callgrind processes at once, their
#: niceness (the PC stays usable: general cores only, below interactive work).
SUBSET_CLIPS = 3
INSTRUCTION_WORKERS = 4
NICE = 10
INSTRUCTIONS = "instructions.jsonl"
COLLECTED = re.compile(r"Collected\s*:\s*(\d+)")
#: The largest gap, in percentage points, between the subset's time and instruction changes
#: that still counts as agreement. Quiet-core CPU time of one encode moves about 0.5-1 % run to
#: run (docs/PROCEDURES.md "Instructions are exact run to run ... wall time ~1 % noise"), so
#: the ratio of three paired encodes moves well under a point; a larger gap is the encoder's
#: memory or branch behaviour changing, which the paid chips must judge (2026-12-01: VVC AMVR
#: at medium counted +3.1 % in callgrind but timed +6.7 % on both chips).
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


def raw_dir(run: Path) -> Path:
    """The run's raw clips on tmpfs (V5), named for the run so screens never share one."""
    return tempdirs.root() / f"nanocodec-localscreen-{run.name}"


def decompress(source: Path, target: Path) -> None:
    """`source` (.yuv.zst) as raw I420 at `target`, renamed into place when whole."""
    part = target.with_name(target.name + ".part")
    # through stdin: zstd ignores a symbolic link given by name (a run's clips are links)
    with open(source, "rb") as given, open(part, "wb") as out:
        subprocess.run(["nice", "-n", str(NICE), "zstd", "-q", "-dc"], stdin=given, stdout=out,
                       check=True)
    part.rename(target)


class ClipStager:
    """Decompresses the encoder's clips ahead of it, in the calling process (outside the timing
    slice), keeping at most PREFETCH on tmpfs."""

    def __init__(self, run: Path) -> None:
        self.run, self.dir = run, raw_dir(run)
        self.stop = threading.Event()
        self.failure: str | None = None
        self.thread = threading.Thread(target=self.loop, daemon=True)

    def __enter__(self) -> "ClipStager":
        self.dir.mkdir(parents=True, exist_ok=True)
        self.thread.start()
        return self

    def __exit__(self, *_exc) -> None:
        self.stop.set()
        self.thread.join()
        shutil.rmtree(self.dir, ignore_errors=True)

    def loop(self) -> None:
        try:
            for clip, _ in pending_units(self.run):
                while len(list(self.dir.glob("*.yuv"))) >= PREFETCH:
                    if self.stop.wait(CLIP_POLL_S):
                        return
                if self.stop.is_set():
                    return
                decompress(self.run / "stage" / "clips" / f"{clip}.yuv.zst",
                           self.dir / f"{clip}.yuv")
        except (OSError, subprocess.CalledProcessError) as why:
            self.failure = f"staging clips: {why}"
            (self.dir / STAGING_FAILED).write_text(self.failure + "\n")  # the encoder stops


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
        self.box = {"clips": raw_dir(run), "streams": self.base / "streams",
                    "bin": bin_dir(jobs_of(run), scratch / "bin"), "cfg": scratch,
                    "series": SERIES}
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
        path = self.box["clips"] / f"{clip}.yuv"
        deadline = time.monotonic() + CLIP_WAIT_S
        while not path.exists():
            if (self.box["clips"] / STAGING_FAILED).exists():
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
            path = self.wait_clip(clip)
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
            path.unlink()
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
            self.write({**rec, "untimed": True, "timing_refused": f"{first}; {why}"})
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
        threads = [threading.Thread(target=guarded, args=(c,)) for c in self.cpus]
        for t in threads:
            t.start()
        for t in threads:
            t.join()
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
    with tempdirs.temp_dir("localscreen-encode") as scratch:
        Encoder(run, cpus, Path(scratch)).run_all()


# --- the instruction counts ----------------------------------------------------------------

def subset_pairs(jobs: list[dict], clips: int) -> list[tuple[dict, dict]]:
    """The matched subset (module doc): (base job, candidate job) at the middle rung of the
    `clips` short-window clips first by the SHA-256 of their name."""
    short = sorted({j["input"] for j in jobs if j["frames"] == min(j["windows"])},
                   key=lambda c: hashlib.sha256(c.encode()).hexdigest())[:clips]
    by_id = {j["id"]: j for j in jobs}
    pairs = []
    for clip in short:
        bases = sorted((j for j in jobs if j["input"] == clip
                        and not j["family"].endswith(CAND_SUFFIX)), key=lambda j: j["rung"])
        base = bases[len(bases) // 2]
        cand_id = base["id"].replace(base["family"], base["family"] + CAND_SUFFIX, 1)
        pairs.append((base, by_id[cand_id]))
    return pairs


def count_instructions(job: dict, clip: Path, work: Path) -> dict:
    """One callgrind run of the job: its instruction count and its stream's SHA-256 (after the
    same strip as the timed encode's, V19)."""
    work.mkdir(parents=True, exist_ok=True)
    stream = work / f"stream{Codec(job['codec']).bitstream_suffix}"
    paths = {"BIN": Path(job["binary_source"]).parent, "INPUT": clip, "OUTPUT": stream,
             "CFG": work}
    argv = box.concrete({**job, "argv": [job["binary_source"], *job["argv"][1:]]}, paths)
    done = subprocess.run(["nice", "-n", str(NICE), "valgrind", "--tool=callgrind",
                           f"--callgrind-out-file={work / 'callgrind.out'}", *argv],
                          cwd=work, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, text=True)
    found = COLLECTED.findall(done.stderr)
    if done.returncode or not found:
        raise RuntimeError(f"{job['id']}: callgrind exit {done.returncode}: "
                           f"{done.stderr[-300:]}")
    strip(stream, Codec(job["codec"]))
    rec = {"id": job["id"], "instructions": int(found[-1]), "stream_sha256": box.sha256(stream)}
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
    taken again). Callgrind runs on the CCD away from the timing cores: validation
    (2026-12-01) saw quiet-core pair ratios spread 3 % (median) while eight callgrind processes
    ran beside them on the shared L3 and memory, 0.7 % once they had finished."""
    os.sched_setaffinity(0, away_from_timing())
    out = series_dir(run) / INSTRUCTIONS
    out.parent.mkdir(parents=True, exist_ok=True)
    have = {r["id"] for r in read_records(out) if "instructions" in r}
    todo = [j for pair in subset_pairs(jobs_of(run), clips) for j in pair if j["id"] not in have]
    if not todo:
        return
    lock = threading.Lock()
    with tempdirs.temp_dir("localscreen-instructions") as scratch:
        scratch = Path(scratch)
        for clip in sorted({j["input"] for j in todo}):
            decompress(run / "stage" / "clips" / f"{clip}.yuv.zst", scratch / f"{clip}.yuv")

        def one(index: int) -> None:
            job = todo[index]
            rec = count_instructions(job, scratch / f"{job['input']}.yuv", scratch / str(index))
            with lock, open(out, "a") as f:
                f.write(json.dumps(rec) + "\n")
            print(f"{job['id']}: {rec['instructions']:,} instructions", flush=True)
        with ThreadPoolExecutor(workers) as pool:
            list(pool.map(one, range(len(todo))))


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
    i = sub.add_parser("instructions", help="the matched subset's callgrind counts")
    i.add_argument("run", type=Path)
    i.add_argument("--workers", type=int, default=INSTRUCTION_WORKERS)
    i.add_argument("--clips", type=int, default=SUBSET_CLIPS)
    a = ap.parse_args()
    if a.step == "encode":
        encode(a.run, tuple(int(c) for c in a.cpus.split(",")))
    else:
        instructions(a.run, a.workers, a.clips)


if __name__ == "__main__":
    main()
