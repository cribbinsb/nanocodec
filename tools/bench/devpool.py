#!/usr/bin/env python3
"""A warm pool of timing boxes per chip, shared by the dev screens (tools/bench/devscreen.py).

    python3 tools/bench/devpool.py serve --series c8i [--boxes MAX] [--idle-minutes 20] \\
        [--reference BINARY]      # started by devscreen when none runs
    python3 tools/bench/devpool.py stop --series c8i --force --reason WHY   # end it now
    python3 tools/bench/devpool.py size --series c8i --boxes 16   # the owner's cap
    python3 tools/bench/devpool.py status
    python3 tools/bench/devpool.py plan        # dry run: the sizing on the live queue and quota

A screen used to launch its own box per chip and spend ~1.5 min of its ~9 on the launch and
setup and ~3.5 min coding its 96 encodes on one core. The pool keeps timing boxes per chip
(fleet.py's queue boxes: box.py, one timed encode at a time on the timing CPU, references and
canaries), staged once, and every screen's units go to whichever box is free.

  - **Size:** automatic (`Sizer`, owner 2026-11-29: "why isn't this fully automatic?"). Each
    driver step sets the chip's target box count, the least of: its demand (the live requests'
    unsettled jobs over what one box codes in DEMAND_MINUTES, measured from the boxes'
    encodes.jsonl),
    its share of the spot headroom (the live quota less every live spot instance and the
    reserves, split between the chips by demand) and `--boxes`
    (MAX_BOXES). While the PC's GPU scoring queue holds more than GPU_BACKLOG_ROUNDS rounds
    the target does not grow: more boxes would only queue more for the GPU. Slots below the
    target launch boxes; a box over it takes no more units and ends once the lower target has
    held for the idle time. Each change goes to pool.log with its reason, and `status` shows
    target against actual.

  - **Requests:** a screen writes `requests/<name>.json` ({"run", "jobs", "pid"}) under the pool's
    directory (`submit`). The driver adds its jobs to one `fleet.WorkQueue`; each unit is one
    clip of one screen, base and candidate interleaved (devscreen.screen_jobs), so its pairs
    stay on one box and core. A box holds at most INBOX_UNITS units not yet coded.
  - **Builds:** each job names its own build (`binary_source` on the PC, `binary_sha256`); the
    driver sends a build to a box before its first unit there (`fleet.BoxFeed.ensure_binary`)
    and box.py checks its SHA-256 (V2). The stage's `nanocodec` is the pool's reference build
    (the timing references and canaries).
  - **Results:** when every job of a request is settled (its record bracketed by references,
    its stream on the PC: fleet's own rule) or quarantined, its records (with the boxes'
    references and canaries) and streams (hard links) go to the request's run, which is merged
    there (`fleet.merge`), and `POOL_DONE` is written in its series directory (`route`).
  - **Reclaims:** fleet's: a lost box gives its unsettled jobs back to the queue and its slot
    launches a replacement, while the account's stop line allows. A box nearing its lifetime
    takes no more units and is replaced.
  - **Idle stop:** with nothing queued or in flight for `--idle-minutes` (aws_warm.py's 20),
    or on `stop`, every box is stopped as fleet stops boxes (references first), the pool's own
    copies of routed streams are removed and the driver ends. A request it never routed is
    taken up by the next pool (`unrouted`) while its screen still runs; devscreen starts one
    when none runs. The streams of unrouted requests stay, and the next driver adopts the
    jobs they settle (`earlier_settled`), so a restart loses only the work in flight.
"""

from __future__ import annotations

import argparse
import fcntl
import json
import math
import os
import subprocess
import sys
import threading
import time
import traceback
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import fleet  # noqa: E402  (beside this file; it puts eval/ and tools/dev on the path)
import report  # noqa: E402
from aws_session import BUILD_BOX_VCPUS, purpose_vcpus, spot_quota, spot_usage  # noqa: E402
from nceval import gpuscore  # noqa: E402

DATA = Path(os.environ.get("NC_DATA_ROOT", Path.home() / "nanocodec-data"))
POOL = DATA / "bench" / "devscreen" / "pool"
#: The chips' timing boxes (the benchmark's two series).
#: c8g.xlarge was tried in place of the .2xlarge (2026-11-29 A/A, docs/aws-cost-guide.md): round
#: sd 0.6-2.8 % and means -0.1 to -1.5 %, too noisy for the gate's dCPU; the .2xlarge stays.
TYPES = {"c8i": "c8i.2xlarge", "c8g": "c8g.2xlarge"}
#: Boxes per chip at most (`--boxes` lowers it); the pool sizes itself below it (`Sizer`). The
#: account's eu-north-1 spot quota is 1200 vCPU (service-quotas L-34B43A08), and every Purpose
#: starting `bench`, these pools included, holds at most fleet.BENCH_VCPU_CAP (1000) of it.
#: There is no 200-vCPU cap on the pools: that is cpu_ab_shard.MAX_RUN_VCPUS, the cap of one
#: CPU A/B run (2026-11-29: the pools ran all night at 9 + 9 boxes under it, by mistake).
#: 80 per chip (coordinator, 2026-11-29 08:20: c8g held at 48 with 94 requests waiting while
#: the quota had room); a driver's slots are made at its start, so a new cap needs a restart.
MAX_BOXES = 80
#: Demand: the boxes that code a chip's queued jobs in about this long.
DEMAND_MINUTES = 10
#: Jobs one box codes in DEMAND_MINUTES when the pool has no recent records of its own
#: (measured 2026-11-29 over ~40 box-hours per chip: 151 on c8i, 134 on c8g).
FALLBACK_JOBS_PER_BOX = 140
#: The box records the measured rate reads (encodes.jsonl changed this recently), and how often
#: it is measured again.
RATE_WINDOW_H = 6
RATE_REFRESH_S = 600
#: How long the spot quota and the region's spot usage are kept before they are asked again.
QUOTA_REFRESH_S = 3600
USAGE_REFRESH_S = 60
#: Spot vCPU the pools leave free beside the build box's (aws_session.BUILD_BOX_VCPUS): other
#: agents' measurement boxes (one 24xlarge: aws_measure, a CPU A/B's share).
OTHERS_RESERVE_VCPUS = 96
#: The GPU ceiling: while more scoring commands wait for a place than this many rounds of the
#: scoring service's places (gpuscore.SERVICE_COMMANDS), the pools do not grow.
GPU_BACKLOG_ROUNDS = 2
#: Each driver's last sizing (`Sizer`), read by the other chip's driver and by `status`; one
#: older than SIZING_FRESH_S is from a driver no longer sizing.
SIZING = "sizing.json"
SIZING_FRESH_S = 120
#: Idle stop: half aws_warm.py's 20 min, so a large pool never sits idle.
IDLE_MINUTES = 10
#: Per box: a spend cap and a lifetime; its slot replaces it when it ends. The session refuses
#: a cap under its worst case, the spot price cap times the lifetime (2026-11-28 21:03:
#: c8i.2xlarge $0.106/h, c8g.2xlarge $0.125/h: $0.21 and $0.25 for 2 h; a $0.25 cap refused
#: every launch at 3 h, and every c8g launch at 2 h).
BOX_BUDGET_USD = 0.32
BOX_LIFETIME_MIN = 120
#: Expected spend of the pools' work: box-hours over the encodes' own hours (references,
#: canaries, set-up) and the boxes' spot prices (BOX_BUDGET_USD's comment), USD per box-hour.
BOX_OVERHEAD = 1.3
BOX_USD_PER_HOUR = {"c8i": 0.106, "c8g": 0.125}
#: The pools' spend over their jobs' own wall time at BOX_USD_PER_HOUR (the references and
#: canaries bracketing every unit, set-up, idle holds): measured 2026-11-30 from the pools'
#: logs since 2026-11-28 against every routed run's job records, c8i $15.05 of $7.49 (2.0x),
#: c8g $23.12 of $9.71 (2.4x).
JOB_WALL_OVERHEAD = 2.2
#: Units a box holds not yet coded: the one it codes and the next, so a screen's 12 units
#: spread over the pool instead of filling the first box's inbox.
INBOX_UNITS = 2
POLL_S = 10
DONE_MARK = "POOL_DONE"
#: A pool's cancelled requests: one empty file per request name, which the driver polls.
CANCELLED = "cancelled"
#: How long a request whose routing raised waits before it is tried again.
ROUTE_RETRY_S = 300
LOCK = "pool.lock"
#: The pool owner's cap on its box count (`size`): it wins over a starter's --boxes, so it survives
#: the screens that re-start a stopped pool at the size they were launched with (2026-11-29:
#: two resizes to 16 came back at 9 within seconds, re-started by waiting screens).
SIZE = "boxes"
STOP = "STOP"
DRIVER_MEMORY = "2G"


def pool_dir(series: str) -> Path:
    return POOL / series


def series_dir(run: Path, series: str) -> Path:
    return run / "series" / series


def done(run: Path, series: str) -> bool:
    return (series_dir(run, series) / DONE_MARK).exists()


# --- the screen's side ---------------------------------------------------------------------

def submit(series: str, run: Path, jobs: list[dict]) -> Path:
    """A screen's request: its run directory and its jobs (with their builds)."""
    requests = pool_dir(series) / "requests"
    requests.mkdir(parents=True, exist_ok=True)
    path = requests / f"{run.name}.json"
    partial = path.with_suffix(".part")
    partial.write_text(json.dumps({"run": str(run), "jobs": jobs, "pid": os.getpid()}))
    partial.rename(path)
    return path


def adopt(series: str, run: Path) -> bool:
    """Make a screen's request this process's (a resumed screen, `devscreen.py judge`): a pool
    that starts takes up only the requests whose screen still runs (`unrouted`), so a request
    left by a screen that ended is coded again only once it is adopted. False when there is
    no request for the run, or it is already routed."""
    path = pool_dir(series) / "requests" / f"{run.name}.json"
    if done(run, series) or not path.exists():
        return False
    request = json.loads(path.read_text())
    submit(series, Path(request["run"]), request["jobs"])
    return True


def running(series: str) -> bool:
    """Whether a driver holds the chip's pool (its lock)."""
    lock = pool_dir(series) / LOCK
    if not lock.exists():
        return False
    with open(lock) as f:
        try:
            fcntl.flock(f, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            return True
        fcntl.flock(f, fcntl.LOCK_UN)
    return False


def stage(series: str, reference: Path, x264: Path, clips: list[Path]) -> Path:
    """The pool's stage, made once per pool directory: the box tools, the reference build as
    `nanocodec`, x264 (the second timing reference); and every clip of `clips` (links), also
    added to a stage made before (the fast front's clips, tools/bench/fastfront.py): a box
    reads a clip from the stage when its first job there is sent (fleet.put_clip), so a
    running pool takes new clips without a restart."""
    home = pool_dir(series)
    if (home / "stage").exists():
        out = home / "stage"
    else:
        bins, cfg = home / "bin", home / "cfg"
        bins.mkdir(parents=True, exist_ok=True)
        cfg.mkdir(exist_ok=True)
        for source, name in ((reference, "nanocodec"), (x264, "x264")):
            if not (bins / name).exists():
                (bins / name).symlink_to(source.resolve())
        out = fleet.stage_tools(home, bins, cfg)
    for clip in clips:
        target = out / "clips" / clip.name
        if not target.is_symlink() and not target.exists():
            target.symlink_to(clip.resolve())
    return home


#: The shared checkout of the integration branch (land.sh keeps it at the landed head): every
#: driver runs its devpool.py, whichever worktree's screen starts it (2026-11-29: chains'
#: stale worktrees started drivers without the restart and routing fixes).
def shared_checkout() -> Path:
    """NC_INTEGRATION_TREE, else the repository's main worktree (the first one git lists:
    the shared checkout, wherever it lives), else this tree."""
    if os.environ.get("NC_INTEGRATION_TREE"):
        return Path(os.environ["NC_INTEGRATION_TREE"])
    listed = subprocess.run(["git", "-C", str(HERE), "worktree", "list", "--porcelain"],
                            capture_output=True, text=True).stdout.splitlines()
    first = next((line.split(" ", 1)[1] for line in listed if line.startswith("worktree ")), None)
    return Path(first) if first else HERE.parents[1]


SHARED_CHECKOUT = shared_checkout()


def driver_script() -> Path:
    """The devpool.py a new driver runs: the shared checkout's, else this one."""
    shared = SHARED_CHECKOUT / "tools" / "bench" / "devpool.py"
    return shared if shared.exists() else HERE / "devpool.py"


def start(series: str, boxes: int | None, idle_minutes: float) -> None:
    """A detached driver for the chip, in a memory-capped scope (fleet.require_capped_scope),
    running the shared checkout's devpool.py (`driver_script`), sized automatically under
    `boxes` when given."""
    home = pool_dir(series)
    log = open(home / "pool.log", "a")
    sizes = ["--boxes", str(boxes)] if boxes else []
    subprocess.Popen(["systemd-run", "--user", "--scope", "--quiet", "-p",
                      f"MemoryMax={DRIVER_MEMORY}", sys.executable, str(driver_script()),
                      "serve", "--series", series, *sizes, "--idle-minutes",
                      str(idle_minutes)],
                     stdout=log, stderr=subprocess.STDOUT, start_new_session=True)


def ensure(series: str, boxes: int | None, idle_minutes: float) -> None:
    """A driver for the chip: started unless one runs (its lock), then waited for."""
    if running(series):
        return
    start(series, boxes, idle_minutes)
    deadline = time.monotonic() + 60
    while not running(series):
        if time.monotonic() > deadline:
            raise SystemExit(f"the {series} pool did not start ({pool_dir(series) / 'pool.log'})")
        time.sleep(1)


# --- the driver ----------------------------------------------------------------------------

def refresh_tools(home: Path) -> list[str]:
    """The stage's box tools (fleet.BOX_SCRIPTS, nceval's fleet.BOX_MODULES) brought to this
    checkout's (the driver runs the shared checkout: the landed head), at the driver's start,
    before any box is launched; the manifests name the commit. A stage is made once per pool
    directory, so until 2026-12-04 the c8i pool's boxes ran box.py as staged on 2026-11-28 and
    no box-side fix reached them. Returns the files changed."""
    stage_dir, changed = home / "stage", []
    sources = [(fleet.REPO / "tools" / "bench" / name, stage_dir / name)
               for name in fleet.BOX_SCRIPTS]
    sources += [(fleet.REPO / "eval" / "nceval" / name, stage_dir / "nceval" / name)
                for name in fleet.BOX_MODULES if name != "__init__.py"]
    for source, target in sources:
        if not target.exists() or target.read_bytes() != source.read_bytes():
            target.write_bytes(source.read_bytes())
            changed.append(str(target.relative_to(stage_dir)))
    if changed:
        for manifest in (home / "manifest.json", stage_dir / "manifest.json"):
            if manifest.exists():
                data = json.loads(manifest.read_text())
                data["procedure_commit"] = fleet.commit()
                manifest.write_text(json.dumps(data, indent=1))
    return changed


def missing_build(request: dict) -> str | None:
    """The first of `request`'s job builds (`binary_source`) no longer on the PC, if any."""
    sources = {j["binary_source"] for j in request["jobs"] if j.get("binary_source")}
    return next((s for s in sorted(sources) if not Path(s).is_file()), None)


def unrouted(home: Path) -> dict[str, dict]:
    """{name: request} of the requests whose runs have no POOL_DONE yet."""
    out = {}
    for path in sorted((home / "requests").glob("*.json")):
        try:
            request = json.loads(path.read_text())
        except json.JSONDecodeError:
            continue
        # a request whose screen has ended (killed, or failed) is no one's to wait for
        if not done(Path(request["run"]), home.name) and fleet.pid_alive(request.get("pid", 0)):
            out[path.stem] = request
    return out


def box_dirs(home: Path, series: str) -> list[Path]:
    """The pool's box directories (`box<slot>-<started>-<generation>`), not fleet's own
    `boxes.jsonl` beside them (2026-11-29: its name matched `box*` and broke routing)."""
    return sorted(p for p in (home / "series" / series).glob("box*-*-*") if p.is_dir())


def box_started(box: Path) -> str:
    """The stamp of the driver that ran a box (`box<slot>-<started>-<generation>`)."""
    return box.name.split("-")[1]


def route(home: Path, series: str, request: dict, settled: set[str],
          quarantined: dict[str, str]) -> None:
    """A finished request's records and streams into its run (module doc). Each settled job
    takes one copy, the latest driver's whose stream is still on the PC: an earlier driver's
    box keeps records whose streams its end removed, and a re-queued job was coded twice
    (2026-11-29: linking such a missing stream killed both pools' routers)."""
    run, ids = Path(request["run"]), {j["id"] for j in request["jobs"]}
    target = series_dir(run, series)
    boxes = sorted(box_dirs(home, series), key=lambda b: (box_started(b), b.name))
    records = {box: fleet.box_records(box) for box in boxes}
    chosen: dict[str, Path] = {}
    for box in boxes:  # later drivers last: their copy wins
        for r in records[box]:
            if report.is_job(r) and r.get("id") in ids & settled and (box / r["stream"]).exists():
                chosen[r["id"]] = box
    for box in boxes:
        if box not in chosen.values():
            continue
        kept = [r for r in records[box] if not report.is_job(r) or chosen.get(r.get("id")) == box]
        (target / box.name / "streams").mkdir(parents=True, exist_ok=True)
        (target / box.name / "encodes.jsonl").write_text(
            "".join(json.dumps(r) + "\n" for r in kept))
        for r in kept:
            if report.is_job(r) and not (target / box.name / r["stream"]).exists():
                os.link(box / r["stream"], target / box.name / r["stream"])
    fleet.merge(run, series)
    (target / DONE_MARK).write_text(json.dumps({
        "settled": len(ids & settled),
        "quarantined": {i: why for i, why in quarantined.items() if i in ids}}) + "\n")


def earlier_settled(home: Path, series: str, started: str) -> set[str]:
    """The job ids earlier drivers' boxes settled (fleet.settled_ids: bracketed by references,
    their streams on the PC), from every box directory but this driver's own."""
    ids: set[str] = set()
    for box in box_dirs(home, series):
        if f"-{started}-" in box.name:
            continue
        settled = fleet.settled_ids(box, keep_streams=True,
                                    divergence=report.DEV_REFERENCE_DIVERGENCE)
        # a removed stream keeps its verified mark: count only streams still on the PC
        ids |= {r["id"] for r in fleet.box_records(box)
                if r.get("id") in settled and r.get("stream") and (box / r["stream"]).exists()}
    return ids


def remove_streams(home: Path, series: str, keep: set[str]) -> int:
    """The pool's own copies of its streams (the routed runs keep theirs), path by path,
    through the retention guard (fleet's PRUNE_OWNER: a scored stream is not kept). The
    streams of `keep` (jobs of requests not yet routed) stay, for the next driver to adopt."""
    sys.path.insert(0, str(HERE.parents[1] / "eval"))
    from nceval.retention import guard
    kept_streams = {r["stream"] for box in box_dirs(home, series)
                    for r in fleet.box_records(box) if r.get("id") in keep and r.get("stream")}
    removed = 0
    for stream in sorted(s for box in box_dirs(home, series) for s in (box / "streams").glob("*")):
        if f"streams/{stream.name}" in kept_streams or stream.name in kept_streams:
            continue
        refused = guard(stream, owner=fleet.PRUNE_OWNER)
        if refused:
            raise SystemExit(f"refused by retention: {refused}")
        stream.unlink()
        removed += 1
    return removed


def fleet_args(series: str, boxes: int) -> argparse.Namespace:
    """fleet's run options for the pool's boxes: no fleet budget, the account's stop line
    (fleet.ACCOUNT_STOP_USD, checked at every launch) is the one spend control (owner,
    2026-11-29)."""
    parser = argparse.ArgumentParser()
    fleet.add_run_args(parser)
    a = parser.parse_args([str(pool_dir(series)), "--series", series, "--type", TYPES[series],
                           "--boxes", str(boxes), "--budget", str(BOX_BUDGET_USD),
                           "--fleet-budget", "inf", "--lifetime",
                           str(BOX_LIFETIME_MIN), "--plan", "devpool", "--dev-screen"])
    a.step, a.type_given = "run", True
    a.types = fleet.resolve_types(a)
    a.type = a.types[0]
    return a


# --- the size ------------------------------------------------------------------------------

def size(demand: int, other_demand: int, free_vcpu: int, actual: int, other_actual: int,
         gpu_waiting: int, cap: int, box_vcpus: int,
         affordable: int | None = None) -> tuple[int, str]:
    """(target boxes, the limit that set it) for one chip. The pools may hold the free spot
    vCPU and the boxes both already hold, and at most `affordable` boxes between them (the
    stop line's room, `affordable_boxes`); this chip takes its demand's share of that, or what
    the other chip's demand leaves, whichever is more. With the GPU's scoring queue over
    GPU_BACKLOG_ROUNDS rounds the target stays at most `actual` (no growth, no forced shrink)."""
    room = max(0, free_vcpu) // box_vcpus + actual + other_actual
    bound = "headroom"
    if affordable is not None and affordable < room:
        room, bound = max(0, affordable), "stop line"
    total = demand + other_demand
    share = room if total == 0 else max(room * demand // total, room - other_demand)
    limits = {"demand": demand, bound: share, "cap": cap}
    reason = min(limits, key=limits.__getitem__)  # the first of equal limits names it
    target = max(0, limits[reason])
    if target > actual and gpu_waiting > GPU_BACKLOG_ROUNDS * gpuscore.SERVICE_COMMANDS:
        return actual, "gpu"
    return target, reason


def affordable_boxes(pool: fleet.Fleet, actual: int, other_actual: int) -> int:
    """The boxes both chips' pools may hold under the account's stop line at BOX_BUDGET_USD
    each: the room the ledger and every other live fleet's commitment leave, plus the boxes
    the pools already hold. Without it the stop line went to whichever chip launched first
    (2026-11-30: c8i took all 18 boxes the room allowed and c8g none)."""
    others = fleet.committed_elsewhere(pool.commitment) + pool.running * BOX_BUDGET_USD
    pools = (actual + other_actual) * BOX_BUDGET_USD  # inside `others`: given back here
    room = fleet.account_stop_usd() - fleet.account_spent() - others + pools
    return max(0, math.floor(room / BOX_BUDGET_USD))


def demand_boxes(outstanding: int, jobs_per_box: float) -> int:
    """The boxes that code `outstanding` jobs in DEMAND_MINUTES."""
    return math.ceil(outstanding / max(jobs_per_box, 1.0))


def jobs_per_box(home: Path, series: str, now: float) -> float:
    """Jobs one box codes in DEMAND_MINUTES: the pool's recent boxes' job records over the
    boxes' spans (references and canaries included, as a box spends them), else
    FALLBACK_JOBS_PER_BOX."""
    jobs, seconds = 0, 0.0
    for box in box_dirs(home, series):
        path = box / "encodes.jsonl"
        if not path.exists() or now - path.stat().st_mtime > RATE_WINDOW_H * 3600:
            continue
        records = fleet.box_records(box)
        timed = [r for r in records if "start_unix" in r and "end_unix" in r]
        if timed:
            jobs += sum(1 for r in records if report.is_job(r))
            seconds += max(r["end_unix"] for r in timed) - min(r["start_unix"] for r in timed)
    if jobs == 0 or seconds <= 0:
        return float(FALLBACK_JOBS_PER_BOX)
    return jobs / seconds * DEMAND_MINUTES * 60


def gpu_waiting() -> int:
    """Scoring commands waiting for a place in the PC's GPU scoring service (gpuscore's
    tickets whose process is alive)."""
    tickets = gpuscore.queue_dir() / gpuscore.TICKET_DIR
    if not tickets.exists():
        return 0
    return sum(1 for t in tickets.iterdir() if fleet.pid_alive(int(t.name.split("-")[1])))


def requested_jobs(home: Path) -> int:
    """Jobs of the requests not yet routed (the queue of a chip whose driver is not sizing:
    an upper bound, its settled jobs included)."""
    return sum(len(r["jobs"]) for r in unrouted(home).values()) if home.exists() else 0


def read_sizing(series: str, now: float) -> dict | None:
    """The chip's driver's last sizing, None when there is none fresh."""
    path = pool_dir(series) / SIZING
    try:
        sizing = json.loads(path.read_text())
    except (OSError, json.JSONDecodeError):
        return None
    return sizing if now - sizing.get("time", 0) <= SIZING_FRESH_S else None


def other_series(series: str) -> str:
    return next(s for s in TYPES if s != series)


class SpotRoom:
    """The region's spot vCPU free for the pools, from the live quota (kept QUOTA_REFRESH_S)
    and every live spot instance (kept USAGE_REFRESH_S): the quota less them, the build box's
    share and OTHERS_RESERVE_VCPUS, and never more than the benchmark cap leaves (the launch's
    own rule, aws_session.Session.room, so a slot never waits on a launch it cannot make). Also
    the pools' running boxes per chip (Purpose bench-devpool)."""

    def __init__(self, ec2, region: str) -> None:
        self.ec2, self.region = ec2, region
        self.quota: tuple[float, int] | None = None
        self.usage: tuple[float, int, dict[str, int]] | None = None

    def free(self, now: float) -> tuple[int, dict[str, int]]:
        """(free vCPU, {series: running pool boxes})."""
        if self.quota is None or now - self.quota[0] > QUOTA_REFRESH_S:
            self.quota = now, spot_quota(self.region)
        if self.usage is None or now - self.usage[0] > USAGE_REFRESH_S:
            used, _ = spot_usage(self.ec2)
            bench = purpose_vcpus(self.ec2, fleet.PURPOSE)
            free = min(self.quota[1] - used - BUILD_BOX_VCPUS - OTHERS_RESERVE_VCPUS,
                       fleet.BENCH_VCPU_CAP - bench)
            self.usage = now, free, self.pool_boxes()
        return self.usage[1], self.usage[2]

    def pool_boxes(self) -> dict[str, int]:
        boxes = {series: 0 for series in TYPES}
        pages = self.ec2.get_paginator("describe_instances").paginate(Filters=[
            {"Name": "tag:Purpose", "Values": [f"{fleet.PURPOSE}-devpool"]},
            {"Name": "instance-state-name", "Values": ["pending", "running"]}])
        for page in pages:
            for reservation in page["Reservations"]:
                for instance in reservation["Instances"]:
                    tags = {t["Key"]: t["Value"] for t in instance.get("Tags", [])}
                    if tags.get("Series") in boxes:
                        boxes[tags["Series"]] += 1
        return boxes


class Sizer:
    """The chip's target box count (module doc, "Size"), set on the pool each driver step.
    A rise takes effect at once; a fall only once it has held for `hold_s` (the idle time), so
    a short lull does not end warm boxes the next screen wants."""

    def __init__(self, series: str, pool: fleet.Fleet, room: SpotRoom, cap: int,
                 hold_s: float) -> None:
        self.series, self.pool, self.room, self.cap = series, pool, room, cap
        self.hold_s = hold_s
        self.home = pool_dir(series)
        self.box_vcpus = fleet.BOX_VCPUS[TYPES[series]]
        self.recent: list[tuple[float, int]] = []  # (time, raw target) over the hold
        self.rate: tuple[float, float] | None = None  # (when, jobs per box)
        self.reason = ""

    def step(self, now: float, outstanding: int) -> None:
        """`outstanding`: the jobs of the live requests not yet settled (`Driver.demand_jobs`)."""
        wall = time.time()
        if self.rate is None or now - self.rate[0] > RATE_REFRESH_S:
            self.rate = now, jobs_per_box(self.home, self.series, wall)
        demand = demand_boxes(outstanding, self.rate[1])
        other = other_series(self.series)
        free, running = self.room.free(now)
        sizing = read_sizing(other, wall)
        other_demand = sizing["demand"] if sizing else demand_boxes(
            requested_jobs(pool_dir(other)), FALLBACK_JOBS_PER_BOX)
        waiting = gpu_waiting()
        actual = self.pool.running
        affordable = affordable_boxes(self.pool, actual, running[other])
        raw, reason = size(demand, other_demand, free, actual, running[other], waiting,
                           self.cap, self.box_vcpus, affordable)
        self.recent = [(t, v) for t, v in self.recent if now - t < self.hold_s] + [(now, raw)]
        target = max(v for _, v in self.recent)
        if target != raw:
            reason = f"{reason} {raw}, held at {target} for the idle time"
        if target != self.pool.target or reason != self.reason:
            print(f"{time.strftime('%H:%M:%S')} size {self.pool.target} -> {target} ({reason}; "
                  f"demand {demand} boxes, other chip {other_demand}; {free} spot vCPU free; "
                  f"{waiting} waiting for the GPU; {actual} running)",
                  flush=True)
        self.pool.target, self.reason = target, reason
        partial = self.home / f"{SIZING}.part"
        partial.write_text(json.dumps({
            "time": wall, "target": target, "actual": actual, "reason": reason,
            "demand": demand, "free_vcpu": free, "gpu_waiting": waiting}))
        partial.rename(self.home / SIZING)


def dry_run() -> None:
    """The sizing each chip's driver would make now, from the live quota and spot usage (AWS
    describe calls only) and the requests on disk (an upper bound on each queue)."""
    import boto3
    now = time.time()
    room = SpotRoom(boto3.client("ec2", region_name=fleet.TIMING_REGION), fleet.TIMING_REGION)
    free, running = room.free(now)
    rate = {s: jobs_per_box(pool_dir(s), s, now) for s in TYPES}
    demand = {s: demand_boxes(requested_jobs(pool_dir(s)), rate[s]) for s in TYPES}
    waiting = gpu_waiting()
    print(f"spot: {free} vCPU free for the pools; pool boxes running {running}; "
          f"{waiting} commands waiting for the GPU")
    for s in TYPES:
        other = other_series(s)
        target, reason = size(demand[s], demand[other], free, running[s], running[other],
                              waiting, MAX_BOXES,
                              fleet.BOX_VCPUS[TYPES[s]])
        print(f"{s}: {requested_jobs(pool_dir(s))} jobs requested, {rate[s]:.0f} jobs per box "
              f"per {DEMAND_MINUTES} min -> demand {demand[s]}; target {target} ({reason}), "
              f"{running[s]} running")


class Driver:
    """The pool's queue and its requests: ingest, route, the size and the idle stop."""

    def __init__(self, series: str, pool: fleet.Fleet, idle_minutes: float,
                 sizer: Sizer | None = None) -> None:
        self.series, self.pool, self.idle_s = series, pool, idle_minutes * 60
        self.sizer = sizer
        self.home = pool_dir(series)
        self.open: dict[str, dict] = {}
        self.idle_since: float | None = None
        # requests whose routing raised, and when: retried every ROUTE_RETRY_S (a transient
        # failure must not park a finished request for the driver's whole life)
        self.unroutable: dict[str, float] = {}
        self.seq = 0  # requests in arrival order: the queue codes the oldest first (fleet.queue_order)
        # jobs earlier drivers of this pool settled (records and streams kept on the PC): a
        # restart keeps them instead of coding them again (2026-11-28: a restart's end deleted
        # 15226 coded streams and the next driver coded them all again)
        self.earlier = earlier_settled(self.home, series, getattr(pool, "started", ""))

    def cancel_requested(self) -> None:
        """Drop the unstarted jobs of every request named in CANCELLED (`devpool.py cancel`) and
        route it as cancelled, so its screen ends with NO VERDICT at once."""
        cancelled = self.home / CANCELLED
        for mark in sorted(cancelled.glob("*")) if cancelled.exists() else []:
            request = self.open.get(mark.name)
            if request is None:
                # not taken up yet (a driver's first step): keep the mark for when it is, unless
                # the request is gone or routed
                path = self.home / "requests" / f"{mark.name}.json"
                waiting = path.exists() and not done(
                    Path(json.loads(path.read_text())["run"]), self.series)
                if waiting:
                    request = json.loads(path.read_text())
                    self.open[mark.name] = request
                else:
                    mark.unlink()
                    continue
            if request is not None:
                dropped = self.close_unrun(mark.name, request, "cancelled (devpool cancel)")
                print(f"request {mark.name}: cancelled ({dropped} jobs dropped)", flush=True)
            mark.unlink()

    def close_unrun(self, name: str, request: dict, why: str) -> int:
        """Route `request` as cancelled with its unstarted jobs dropped (`why` for each), so its
        screen ends with NO VERDICT at once; returns the jobs dropped."""
        ids = {j["id"] for j in request["jobs"]}
        dropped = self.pool.queue.cancel(ids)
        target = series_dir(Path(request["run"]), self.series)
        target.mkdir(parents=True, exist_ok=True)
        (target / DONE_MARK).write_text(json.dumps({
            "settled": 0, "cancelled": True, "quarantined": {i: why for i in ids}}) + "\n")
        self.open.pop(name, None)
        return dropped

    def demand_jobs(self, live: dict[str, dict]) -> int:
        """The jobs of the live requests (`unrouted`: their screens still run, not yet routed
        or cancelled) not yet settled. Never the queue's own count: it kept the entries of
        finished, cancelled or abandoned requests (2026-11-30: a pool held an idle box 20+ min
        on a demand of ~25 jobs with no request waiting)."""
        return self.pool.queue.unsettled_among(
            {j["id"] for request in live.values() for j in request["jobs"]})

    def step(self, now: float) -> None:
        self.cancel_requested()
        live = unrouted(self.home)
        for name, request in live.items():
            if name not in self.open:
                gone = missing_build(request)
                if gone is not None:
                    # every box sent one of its jobs would fail on it and be replaced, until the
                    # slots give up (2026-11-30: an 11-29 request whose build the cache had
                    # evicted, its screen's pid reused, left the c8g pool with no box)
                    self.close_unrun(name, request, f"build gone: {gone}")
                    print(f"request {name}: refused, its build is gone ({gone})", flush=True)
                    continue
                self.open[name] = request
                self.seq += 1
                jobs = [{**job, "queue_seq": self.seq} for job in request["jobs"]]
                kept = [j for j in jobs if j["id"] in self.earlier]
                self.pool.queue.add([j for j in jobs if j["id"] not in self.earlier])
                self.pool.queue.adopt_settled(kept)
                print(f"request {name}: {len(jobs)} jobs ({len(kept)} settled by an earlier "
                      f"driver)", flush=True)
        self.resize(now, self.demand_jobs(live))
        queue = self.pool.queue
        for name, request in list(self.open.items()):
            ids = {j["id"] for j in request["jobs"]}
            failed_at = self.unroutable.get(name)
            if failed_at is not None and now - failed_at < ROUTE_RETRY_S:
                continue
            if not ids <= queue.settled | set(queue.quarantined):
                continue
            try:
                route(self.home, self.series, request, queue.settled, queue.quarantined)
            except Exception:  # noqa: BLE001 (one request's failure must not stop the router)
                self.unroutable[name] = now
                print(f"request {name}: routing failed, retried in {ROUTE_RETRY_S} s:\n"
                      f"{traceback.format_exc()}", flush=True)
                continue
            del self.open[name]
            self.unroutable.pop(name, None)
            print(f"request {name}: routed", flush=True)
        if (self.home / STOP).exists():
            print("stopped (STOP)", flush=True)
            self.pool.stop.set()
        elif self.open or not queue.idle():
            self.idle_since = None
        elif self.idle_since is None:
            self.idle_since = now
        elif now - self.idle_since >= self.idle_s:
            print(f"idle for {self.idle_s / 60:g} min: stopping the pool", flush=True)
            self.pool.stop.set()

    def resize(self, now: float, outstanding: int) -> None:
        """The pool's target (`Sizer`); a sizing that fails keeps the last target and never
        stops the routing."""
        if self.sizer is None:
            return
        try:
            self.sizer.step(now, outstanding)
        except Exception:  # noqa: BLE001 (an AWS describe error must not stop the router)
            print(f"sizing failed, target kept at {self.pool.target}:\n"
                  f"{traceback.format_exc()}", flush=True)
            return

    def loop(self) -> None:
        while not self.pool.stop.is_set():
            try:
                self.step(time.monotonic())
            except Exception:  # noqa: BLE001 (a dead router routes nothing while boxes code)
                print(f"router step failed:\n{traceback.format_exc()}", flush=True)
            self.pool.stop.wait(POLL_S)


def serve(a) -> None:
    fleet.require_capped_scope()
    home = pool_dir(a.series)
    if not (home / "stage").exists():
        raise SystemExit(f"refused: {home} is not staged (devscreen stages it)")
    with open(home / LOCK, "a") as lock:
        try:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            raise SystemExit(f"a {a.series} pool driver already runs") from None
        (home / STOP).unlink(missing_ok=True)
        changed = refresh_tools(home)
        if changed:
            print(f"stage tools refreshed from {fleet.REPO}: {', '.join(changed)}", flush=True)
        args = fleet_args(a.series, a.boxes)
        stop = threading.Event()
        pool = fleet.Fleet(args, [], stop, planned=[], persistent=True, inbox_units=INBOX_UNITS)
        pool.base.mkdir(parents=True, exist_ok=True)
        pool.target = 0  # no box until the first sizing
        sizer = Sizer(a.series, pool, SpotRoom(pool.clients("ec2", args.region), args.region),
                      a.boxes, a.idle_minutes * 60)
        driver = Driver(a.series, pool, a.idle_minutes, sizer)
        router = threading.Thread(target=driver.loop)
        router.start()
        logs = {i: pool.base / f"slot{i}-{pool.started}.log" for i in range(a.boxes)}
        failed = fleet.drive(logs, lambda index, _stop: fleet.slot(pool, index), stop)
        stop.set()
        router.join()
        driver.step(time.monotonic())  # route what the boxes' last records settled
        keep = {j["id"] for request in driver.open.values() for j in request["jobs"]}
        print(f"{a.series} pool ended: about ${pool.spent:.2f}; "
              f"{remove_streams(home, a.series, keep)} stream copies removed, those of "
              f"{len(driver.open)} unrouted requests kept; slots failed: {failed or 'none'}",
              flush=True)


def stop_pool(series: str, force: bool, reason: str) -> None:
    """Ask the chip's driver to stop. Refused without `force`: a stop ends every box and its
    work in flight, and twice on 2026-11-28 a stop cost the night thousands of encodes. The
    caller (user, pid, parent command) and reason go to the pool's log."""
    if not force:
        raise SystemExit("refused: a pool stop ends every box and its work in flight; give "
                         "--force and --reason if you mean it (the pool idle-stops on its own)")
    try:
        parent = Path(f"/proc/{os.getppid()}/cmdline").read_bytes().replace(b"\0", b" ")
    except OSError:
        parent = b"?"
    home = pool_dir(series)
    with open(home / "pool.log", "a") as log:
        log.write(f"{time.strftime('%Y-%m-%d %H:%M:%S')} STOP requested by "
                  f"{os.environ.get('USER', '?')} pid {os.getpid()} (parent: "
                  f"{parent.decode(errors='replace')[:200].strip()}): {reason or 'no reason'}\n")
    (home / STOP).write_text(reason)


def status() -> None:
    for series in TYPES:
        home = pool_dir(series)
        open_requests = unrouted(home) if home.exists() else {}
        sizing = read_sizing(series, time.time())
        size_note = (f", {sizing['actual']} boxes of target {sizing['target']} "
                     f"({sizing['reason']})" if sizing else "")
        print(f"{series}: {'running' if running(series) else 'not running'}, "
              f"{len(open_requests)} requests waiting{size_note}")


def main(argv: list[str] | None = None) -> None:
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    sub = ap.add_subparsers(dest="step", required=True)
    sv = sub.add_parser("serve")
    sv.add_argument("--series", required=True, choices=sorted(TYPES))
    sv.add_argument("--boxes", type=int, default=MAX_BOXES,
                    help=f"most boxes (default {MAX_BOXES}); the pool sizes itself below it")
    # Ignored (owner, 2026-11-29: the account's stop line is the one spend control); accepted
    # so that screens started before that change can still start a pool. Remove after 2026-12-01.
    sv.add_argument("--fleet-budget", type=float, help=argparse.SUPPRESS)
    sv.add_argument("--idle-minutes", type=float, default=IDLE_MINUTES)
    ca = sub.add_parser("cancel", help="drop queued requests' unstarted jobs (a live driver "
                        "polls for it; no restart)")
    ca.add_argument("--series", required=True, choices=sorted(TYPES))
    ca.add_argument("requests", nargs="+", help="request names (a run directory's name)")
    st = sub.add_parser("stop")
    st.add_argument("--series", required=True, choices=sorted(TYPES))
    st.add_argument("--force", action="store_true",
                    help="required: a stop ends the boxes and their work in flight")
    st.add_argument("--reason", default="", help="why, written to pool.log with the caller")
    sz = sub.add_parser("size", help="the pool owner's cap on its box count, over any starter's "
                        "--boxes (remove the pool's `boxes` file for MAX_BOXES)")
    sz.add_argument("--series", required=True, choices=sorted(TYPES))
    sz.add_argument("--boxes", type=int, required=True)
    sub.add_parser("status")
    sub.add_parser("plan", help="dry run: the sizing on the live queue and quota (describe "
                   "calls only)")
    a = ap.parse_args(argv)
    if a.step == "serve":
        sized = pool_dir(a.series) / SIZE
        a.boxes = int(sized.read_text()) if sized.exists() else a.boxes
        serve(a)
    elif a.step == "size":
        pool_dir(a.series).mkdir(parents=True, exist_ok=True)
        (pool_dir(a.series) / SIZE).write_text(f"{a.boxes}\n")
        print(f"{a.series}: the next driver sizes itself under {a.boxes} boxes (a running one "
              f"keeps its cap until it is stopped)")
    elif a.step == "cancel":
        cancelled = pool_dir(a.series) / CANCELLED
        cancelled.mkdir(parents=True, exist_ok=True)
        for name in a.requests:
            (cancelled / Path(name).name.removesuffix(".json")).write_text("")
        print(f"{len(a.requests)} request(s) marked cancelled; the {a.series} driver drops them "
              f"at its next step")
    elif a.step == "stop":
        stop_pool(a.series, a.force, a.reason)
    elif a.step == "plan":
        dry_run()
    else:
        status()


if __name__ == "__main__":
    main()
