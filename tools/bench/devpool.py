#!/usr/bin/env python3
"""A warm pool of timing boxes per chip, shared by the dev screens (tools/bench/devscreen.py).

    python3 tools/bench/devpool.py serve --series c8i [--boxes 6] [--idle-minutes 20] \\
        [--fleet-budget USD] [--reference BINARY]      # started by devscreen when none runs
    python3 tools/bench/devpool.py stop --series c8i --force --reason WHY   # end it now
    python3 tools/bench/devpool.py size --series c8i --boxes 16   # the owner's pool size
    python3 tools/bench/devpool.py status

A screen used to launch its own box per chip and spend ~1.5 min of its ~9 on the launch and
setup and ~3.5 min coding its 96 encodes on one core. The pool keeps up to `--boxes` timing
boxes per chip (fleet.py's queue boxes: box.py, one timed encode at a time on the timing CPU,
references and canaries), staged once, and every screen's units go to whichever box is free.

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
    launches a replacement, while the pool's fleet budget allows. A box nearing its lifetime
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
import os
import subprocess
import sys
import threading
import time
import traceback
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import fleet  # noqa: E402  (beside this file)
import report  # noqa: E402

DATA = Path(os.environ.get("NC_DATA_ROOT", Path.home() / "nanocodec-data"))
POOL = DATA / "bench" / "devscreen" / "pool"
#: The chips' timing boxes (the benchmark's two series).
#: c8g.xlarge was tried in place of the .2xlarge (2026-11-29 A/A, docs/aws-cost-guide.md): round
#: sd 0.6-2.8 % and means -0.1 to -1.5 %, too noisy for the gate's dCPU; the .2xlarge stays.
TYPES = {"c8i": "c8i.2xlarge", "c8g": "c8g.2xlarge"}
#: Boxes per chip: 16 + 16 2xlarge = 256 spot vCPU (coordinator, 2026-11-29 07:35). The account's
#: spot quota is 1200 vCPU (service-quotas L-34B43A08) and the benchmark fleets hold at most
#: fleet.BENCH_VCPU_CAP (1000) of it; the "200-vCPU cap" these pools were sized under all night
#: is cpu_ab_shard.MAX_RUN_VCPUS, a limit of one CPU A/B run, which does not apply here. Equal
#: counts per chip (coordinator 02:42: the queues swing between chips and chasing them costs
#: more than it saves). Cost is set by the work, not the box count: boxes idle-stop quickly.
DEFAULT_BOXES = {"c8i": 16, "c8g": 16}
#: Idle stop: half aws_warm.py's 20 min, so a large pool never sits idle.
IDLE_MINUTES = 10
#: Per box: a spend cap and a lifetime; its slot replaces it when it ends. The session refuses
#: a cap under its worst case, the spot price cap times the lifetime (2026-11-28 21:03:
#: c8i.2xlarge $0.106/h, c8g.2xlarge $0.125/h: $0.21 and $0.25 for 2 h; a $0.25 cap refused
#: every launch at 3 h, and every c8g launch at 2 h).
BOX_BUDGET_USD = 0.32
BOX_LIFETIME_MIN = 120
#: The pool's fleet budget per chip by default (replacements included): every running box's
#: cap is counted (fleet.Fleet.may_launch), so it must hold DEFAULT_BOXES caps.
FLEET_BUDGET_USD = 8.0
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
#: The pool owner's box count (`size`): it wins over a starter's --boxes, so a resize survives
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
    """The pool's stage, once per pool directory: the box tools, the reference build as
    `nanocodec`, x264 (the second timing reference) and every clip (links)."""
    home = pool_dir(series)
    if (home / "stage").exists():
        return home
    bins, cfg = home / "bin", home / "cfg"
    bins.mkdir(parents=True, exist_ok=True)
    cfg.mkdir(exist_ok=True)
    for source, name in ((reference, "nanocodec"), (x264, "x264")):
        if not (bins / name).exists():
            (bins / name).symlink_to(source.resolve())
    out = fleet.stage_tools(home, bins, cfg)
    for clip in clips:
        (out / "clips" / clip.name).symlink_to(clip.resolve())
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


def start(series: str, boxes: int | None, fleet_budget: float, idle_minutes: float) -> None:
    """A detached driver for the chip, in a memory-capped scope (fleet.require_capped_scope),
    running the shared checkout's devpool.py (`driver_script`) at its own default box count
    unless `boxes` is given."""
    home = pool_dir(series)
    log = open(home / "pool.log", "a")
    sizes = ["--boxes", str(boxes)] if boxes else []
    subprocess.Popen(["systemd-run", "--user", "--scope", "--quiet", "-p",
                      f"MemoryMax={DRIVER_MEMORY}", sys.executable, str(driver_script()),
                      "serve", "--series", series, *sizes, "--fleet-budget",
                      str(fleet_budget), "--idle-minutes", str(idle_minutes)],
                     stdout=log, stderr=subprocess.STDOUT, start_new_session=True)


def ensure(series: str, boxes: int | None, fleet_budget: float, idle_minutes: float) -> None:
    """A driver for the chip: started unless one runs (its lock), then waited for."""
    if running(series):
        return
    start(series, boxes, fleet_budget, idle_minutes)
    deadline = time.monotonic() + 60
    while not running(series):
        if time.monotonic() > deadline:
            raise SystemExit(f"the {series} pool did not start ({pool_dir(series) / 'pool.log'})")
        time.sleep(1)


# --- the driver ----------------------------------------------------------------------------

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


def fleet_args(series: str, boxes: int, fleet_budget: float) -> argparse.Namespace:
    """fleet's run options for the pool's boxes."""
    parser = argparse.ArgumentParser()
    fleet.add_run_args(parser)
    a = parser.parse_args([str(pool_dir(series)), "--series", series, "--type", TYPES[series],
                           "--boxes", str(boxes), "--budget", str(BOX_BUDGET_USD),
                           "--fleet-budget", str(fleet_budget), "--lifetime",
                           str(BOX_LIFETIME_MIN), "--plan", "devpool", "--dev-screen"])
    a.step, a.type_given = "run", True
    a.types = fleet.resolve_types(a)
    a.type = a.types[0]
    return a


class Driver:
    """The pool's queue and its requests: ingest, route, and the idle stop."""

    def __init__(self, series: str, pool: fleet.Fleet, idle_minutes: float) -> None:
        self.series, self.pool, self.idle_s = series, pool, idle_minutes * 60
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
                ids = {j["id"] for j in request["jobs"]}
                dropped = self.pool.queue.cancel(ids)
                target = series_dir(Path(request["run"]), self.series)
                target.mkdir(parents=True, exist_ok=True)
                (target / DONE_MARK).write_text(json.dumps({
                    "settled": 0, "cancelled": True,
                    "quarantined": {i: "cancelled (devpool cancel)" for i in ids}}) + "\n")
                del self.open[mark.name]
                print(f"request {mark.name}: cancelled ({dropped} jobs dropped)", flush=True)
            mark.unlink()

    def step(self, now: float) -> None:
        self.cancel_requested()
        for name, request in unrouted(self.home).items():
            if name not in self.open:
                self.open[name] = request
                self.seq += 1
                jobs = [{**job, "queue_seq": self.seq} for job in request["jobs"]]
                kept = [j for j in jobs if j["id"] in self.earlier]
                self.pool.queue.add([j for j in jobs if j["id"] not in self.earlier])
                self.pool.queue.adopt_settled(kept)
                print(f"request {name}: {len(jobs)} jobs ({len(kept)} settled by an earlier "
                      f"driver)", flush=True)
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
        args = fleet_args(a.series, a.boxes, a.fleet_budget)
        stop = threading.Event()
        pool = fleet.Fleet(args, [], stop, planned=[], persistent=True, inbox_units=INBOX_UNITS)
        pool.base.mkdir(parents=True, exist_ok=True)
        driver = Driver(a.series, pool, a.idle_minutes)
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
        print(f"{series}: {'running' if running(series) else 'not running'}, "
              f"{len(open_requests)} requests waiting")


def main(argv: list[str] | None = None) -> None:
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    sub = ap.add_subparsers(dest="step", required=True)
    sv = sub.add_parser("serve")
    sv.add_argument("--series", required=True, choices=sorted(TYPES))
    sv.add_argument("--boxes", type=int, help="default: the chip's DEFAULT_BOXES")
    sv.add_argument("--fleet-budget", type=float, default=FLEET_BUDGET_USD)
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
    sz = sub.add_parser("size", help="the pool owner's box count, over any starter's --boxes")
    sz.add_argument("--series", required=True, choices=sorted(TYPES))
    sz.add_argument("--boxes", type=int, required=True)
    sub.add_parser("status")
    a = ap.parse_args(argv)
    if a.step == "serve":
        sized = pool_dir(a.series) / SIZE
        a.boxes = int(sized.read_text()) if sized.exists() else a.boxes or DEFAULT_BOXES[a.series]
        serve(a)
    elif a.step == "size":
        pool_dir(a.series).mkdir(parents=True, exist_ok=True)
        (pool_dir(a.series) / SIZE).write_text(f"{a.boxes}\n")
        print(f"{a.series}: the next driver runs {a.boxes} boxes (a running one keeps its "
              f"count until it is stopped)")
    elif a.step == "cancel":
        cancelled = pool_dir(a.series) / CANCELLED
        cancelled.mkdir(parents=True, exist_ok=True)
        for name in a.requests:
            (cancelled / Path(name).name.removesuffix(".json")).write_text("")
        print(f"{len(a.requests)} request(s) marked cancelled; the {a.series} driver drops them "
              f"at its next step")
    elif a.step == "stop":
        stop_pool(a.series, a.force, a.reason)
    else:
        status()


if __name__ == "__main__":
    main()
