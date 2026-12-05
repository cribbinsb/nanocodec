"""Box side of nc-remote: run one agent's command in a job slot (standard library only).

tools/dev/nc_remote.py sends this file's text over SSH (`python3 -c`), so the
box always runs the PC's version:

    python3 -c <this file> [--outputs RUN_ID PATHS_JSON] [--queue-limit S] [--tree KEY] NAME COMMIT JOBS COMMAND [KEY=VALUE ...]

(--queue-limit: give up with STATUS_REQUEUE, not started, after S s without a slot.)

(nc-remote passes NC_BUILD_DIRTY=<hash of the local changes, or empty> as the
first KEY=VALUE: with NC_BUILD_COMMIT it stamps the build, tools/dev/build_stamp.py.)
    python3 -c <this file> --status      (the slots and the queue)
    python3 -c <this file> --drop NAME... (remove jobs whose worktree is gone)
    python3 -c <this file> --drop-trees KEY... (remove targets whose worktree is gone)
    python3 -c <this file> --unfetched   (the finished jobs' outputs not yet fetched, JSON lines)
    python3 -c <this file> --fetched NAME RUN_ID (the PC has them: drop the marker)

It waits for a free slot (one flock'd file per slot under ~/ncbox/slots; the
idle watchdog of nc_remote_box.sh counts a held slot as busy), then runs
COMMAND with bash in ~/ncbox/jobs/NAME/src, the job name's synced copy of the
worktree, where `target` is a link to the worktree's CARGO_TARGET_DIR kept on
the box (~/ncbox/trees/KEY/target; KEY names the worktree, `--tree`). Every job
name of one worktree (`x`, `x-gate`, `x-test`) shares that one incremental
target (before 2026-12-03 each name had its own: four cold builds), and cargo's
build-directory lock serialises two builds in it (the second waits, "Blocking
waiting for file lock on build directory", it does not fail). Each name keeps
its own source copy, so parallel jobs' syncs never collide (frame_cost runs
from one worktree in parallel); stamp_sources gives every copy of one content the
same mtime, so cargo's mtime freshness is right across the copies. Its output
streams straight back over SSH and this process exits with its status. When the
SSH link closes (the caller was interrupted), stdin reaches EOF and the job's
whole process group is killed, so nothing runs on unattended.

Outputs never stay behind (2026-11-24: 19 finished PGO builds, ~$2.7, were lost when an
idle box was replaced). With `--outputs`, the job's declared `--fetch` paths are recorded
when it ends, finished or killed, in ~/ncbox/jobs/NAME/unfetched/RUN_ID.json (UNFETCHED).
The calling `run` fetches them and drops the marker; if that caller has gone, `nc-remote
reap` does. While a marker of this boot exists, the box's idle watchdog
(nc_remote_idle.sh) does not shut it down, the PC does not stop or replace it, and
eviction keeps that job's directory. At the end, files the job left in the box's home
outside the job tree and the declared outputs are reported (undeclared_writes): they
would be lost with the box.

Disk (janitor, at every job start): per-name targets of the old layout are removed
once no job of their name runs; while fewer than PRUNE_FREE_BYTES are free, job copies
and worktree targets unused for PRUNE_IDLE_HOURS go, least recently used first; while
fewer than MIN_FREE_BYTES are free, any idle one goes (never a running or waiting job's,
one holding unfetched outputs, nor PROTECTED; 2026-12-03: 96 job directories held 111 GB
and a whole-pool run died with DiskBudgetExceeded).

Dependency cache warming (fetch_preflight, before a job takes its slot): offline builds
(`cargo build --frozen`, tools/web/build.sh) need every crate of Cargo.lock in the box's
cargo cache, and a new box (replaced every ~12 h, or after a reclaim) starts with whatever
its image held (2026-12-05: 2 crates; the first verify after landing failed on `bumpalo`
under --frozen). So `cargo fetch --locked` runs once per cargo home and Cargo.lock content,
fetching for every target (wasm32 included), and a stamp named by the lock's sha256 under
the cargo home (FETCH_STAMPS) skips it after. It warms the cache; it is not a lock check:
the stamp says only that a fetch of those lock bytes once succeeded, not that today's
manifests agree with them (the builds' own --locked/--frozen check that). A failed fetch
does not start the job and is reported as ENVIRONMENT INCOMPLETE (INCOMPLETE), so land.sh's
verify records the part as not verified, never as a failed check.

A job records itself in ~/ncbox/jobs/NAME/waiting.json while it waits for a
slot and in running.json while it runs; `--status` reads them. A record lives only
as long as its process on this boot (live_records): one whose process is gone, or
which predates the box's boot (a record baked into the image, or left by a reclaim),
is removed when read, so it never shows as holding a slot or as waiting (2026-11-21:
a five-day-old av1-writer record, baked into the AMI, showed in a verifier slot).

Every finished job appends one line to ~/ncbox/occupancy.jsonl (OCCUPANCY_LOG: its
slot, wait for it, run time, status and the slots busy when it started); `nc-remote reap`
copies new lines to the PC and `nc-remote occupancy` summarises them, to size the box
(docs/aws-cost-guide.md, build box).
"""

import calendar
import fcntl
import hashlib
import select
import json
import os
import shutil
import signal
import subprocess
import sys
import threading
import time
from pathlib import Path

BOX = Path.home() / "ncbox"
SLOT_POLL_SECONDS = 2
#: Below this much free disk the job warns (agents' targets fill the root volume).
LOW_DISK_BYTES = 20 << 30
#: Below this much free disk a starting job first evicts the least recently used other
#: jobs' directories (their targets: a rebuild there is incremental from scratch, the
#: sync re-sends the tree), never a running or waiting job's, nor PROTECTED ones
#: (2026-11-21: the 193 GB volume reached 2 GiB free, 156 GB of it job directories).
MIN_FREE_BYTES = 40 << 30
#: Kept by eviction: the verifier's targets and aws_cpu_ab's warm build directories.
PROTECTED = ("verifier", "cpuab-")
#: Below this much free disk a starting job removes job copies and worktree targets not
#: used for PRUNE_IDLE_HOURS (least recently used first): kept warm while there is room.
PRUNE_FREE_BYTES = 80 << 30
PRUNE_IDLE_HOURS = 6
LAST_USED = "last-used"
#: One directory per worktree (nc-remote --tree): its target and its source stamps.
TREES = "trees"
#: A tree's record of each source file's content hash and the mtime every copy gets.
STAMPS = "stamps.json"
#: A tree's live jobs and the content of their sources (stamp_sources).
CLAIMS = "claims.json"
#: Never stamped or hashed: the target link and the jobs' own outputs.
UNSTAMPED = ("target", "remote-out")
OCCUPANCY_LOG = BOX / "occupancy.jsonl"
#: Exit status when the caller went away and the job was killed.
STATUS_ABANDONED = 255
#: Exit status of a job refused because the box has a spot interruption notice: nc-remote
#: waits for the box to go and runs the command on its replacement (nc_remote.cmd_run).
STATUS_SPOT_NOTICE = 254
#: Exit status of a job that waited --queue-limit seconds for a slot and did not start:
#: nc-remote then runs it on the overflow box (nc_remote.cmd_run). 2026-12-04: a job that
#: had queued here never moved, while the overflow box stood with 12 free slots.
STATUS_REQUEUE = 253
#: Per finished job with declared outputs: jobs/NAME/UNFETCHED/RUN_ID.json until fetched.
UNFETCHED = "unfetched"
#: Home entries that are the box's own caches and tools, never a job's output.
HOME_CACHES = (".cargo", ".rustup", ".cache", ".cmake", ".local", ".config", ".npm", ".ssh",
               "ncbox", "nanocodec-data/clips")
#: Home files any shell leaves behind.
HOME_NOISE = (".bash_history", ".python_history", ".lesshst", ".viminfo", ".wget-hsts",
              ".sudo_as_admin_successful")
#: How many groups of undeclared files a warning names.
UNDECLARED_SHOWN = 8
#: The spot interruption notice (IMDSv2), posted about two minutes before a reclaim.
IMDS = "http://169.254.169.254/latest"
NOTICE_POLL_SECONDS = 10


#: Under the cargo home: one empty file per Cargo.lock sha256 whose crates are all fetched.
FETCH_STAMPS = "nanocodec-fetched"
#: The report of a box that lacks what the checks need: land.sh's verify
#: (environment_incomplete) finds it in a part's log and records the part as not verified
#: rather than failed; the status alone cannot say this (any job may exit with it). The
#: same words as nc_remote_data.py's report (this file imports nothing of ours).
INCOMPLETE = "ENVIRONMENT INCOMPLETE on the build box"
#: Exit status of a job not started because its locked dependencies could not be fetched
#: (EX_TEMPFAIL, as nc_remote_data.INCOMPLETE_EXIT: the check did not run).
STATUS_FETCH_FAILED = 75
#: cargo fetch's stdout goes to the job's stderr: the job's stdout stays the command's own.
STDERR_FD = 2


#: How a job's COMMAND runs: with pipefail, a pipeline's status is its failing stage's, not
#: its last stage's (2026-12-04: `cargo test ... | grep FAILED` printed 2 failed VVC tests,
#: then "exit 0").
JOB_SHELL = ("bash", "-o", "pipefail", "-c")

def say(message: str) -> None:
    print(f"[nc-remote] {message}", file=sys.stderr, flush=True)


def touch_activity() -> None:
    (BOX / "activity").touch()


def now() -> str:
    return time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime())


def boot_time() -> float:
    for line in Path("/proc/stat").read_text().splitlines():
        if line.startswith("btime "):
            return float(line.split()[1])
    return 0.0


def live_records(name: str) -> list[tuple[Path, dict]]:
    """The jobs' `name` records (running.json, waiting.json) whose process is alive and
    began on this boot; the others are removed."""
    booted = boot_time()
    live = []
    for path in (BOX / "jobs").glob(f"*/{name}"):
        try:
            record = json.loads(path.read_text())
            started = calendar.timegm(time.strptime(record.get("started") or record["since"],
                                                    "%Y-%m-%dT%H:%M:%SZ"))
            alive = started >= booted and Path(f"/proc/{int(record['pid'])}").exists()
        except (OSError, ValueError, KeyError):
            alive = False  # unreadable, or from before records carried their pid
        if alive:
            live.append((path, record))
        else:
            path.unlink(missing_ok=True)
    return live


def slot_held(path: Path) -> bool:
    with open(path, "a") as handle:
        try:
            fcntl.flock(handle, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            return True
    return False


def print_status() -> None:
    """One line per slot (free, or the job holding it) and the jobs waiting."""
    running = {job["slot"]: (path.parent.name, job) for path, job in live_records("running.json")}
    for slot in sorted((BOX / "slots").iterdir(), key=lambda p: int(p.name)):
        # A running.json whose slot lock is free belongs to a job that died
        # without cleanup (e.g. a spot reclaim): the slot is free.
        if slot.name in running and slot_held(slot):
            name, job = running[slot.name]
            print(f"  slot {slot.name}: {name} since {job['started']}: {job['command'][:100]}")
        else:
            print(f"  slot {slot.name}: {'busy' if slot_held(slot) else 'free'}")
    waiting = sorted((record["since"], path.parent.name)
                     for path, record in live_records("waiting.json"))
    print(f"  queue: {len(waiting)} waiting" + "".join(
        f"\n    {name} since {since}" for since, name in waiting))
    markers = [marker for _, marker in unfetched_markers()]
    print(f"  unfetched outputs: {len(markers)}" + "".join(
        f"\n    {m['name']} (run {m['run_id']}, ended {m['ended']}): {', '.join(m['paths'])}"
        for m in markers))


def caller_gone(timeout: float) -> bool:
    """Wait up to `timeout` s; True when our stdin (the SSH channel) has closed."""
    readable, _, _ = select.select([sys.stdin], [], [], timeout)
    return bool(readable) and not os.read(sys.stdin.fileno(), 1)


#: The first slots are kept for land.sh's verify parts (job names starting VERIFIER):
#: verify never queues behind agents' jobs; other jobs use the rest.
VERIFIER_SLOTS = 2
VERIFIER = "verifier-"


def job_slots(name: str) -> list[Path]:
    slots = sorted((BOX / "slots").iterdir(), key=lambda p: int(p.name))
    return slots if name.startswith(VERIFIER) else slots[VERIFIER_SLOTS:]


def print_free() -> None:
    """`free_slots oldest_wait_seconds`: the slots an agent's job could take now, and
    how long the oldest waiting job has waited (nc-remote's overflow decision)."""
    free = sum(1 for path in job_slots("") if not slot_held(path))
    since = [record["since"] for _, record in live_records("waiting.json")]
    waited = max((time.time() - calendar.timegm(time.strptime(s, "%Y-%m-%dT%H:%M:%SZ"))
                  for s in since), default=0)
    print(free, int(waited))


def take_slot(waiting: Path, name: str, limit_s: float | None = None):
    """Block until a slot file is locked (the job's `waiting` record already written);
    returns its open file (the lock) and its name, or None after `limit_s` seconds
    without one (the job has not started; its caller places it again)."""
    slots = job_slots(name)
    announced = False
    started = time.monotonic()
    while True:
        for path in slots:
            handle = open(path, "w")
            try:
                fcntl.flock(handle, fcntl.LOCK_EX | fcntl.LOCK_NB)
                waiting.unlink(missing_ok=True)
                return handle, path.name
            except BlockingIOError:
                handle.close()
        if not announced:
            print(f"[nc-remote] all {len(slots)} slots busy, waiting", file=sys.stderr, flush=True)
            announced = True
        if limit_s is not None and time.monotonic() - started >= limit_s:
            print(f"[nc-remote] no slot in {limit_s:.0f} s: not started here",
                  file=sys.stderr, flush=True)
            waiting.unlink(missing_ok=True)
            return None
        touch_activity()
        if caller_gone(SLOT_POLL_SECONDS):
            waiting.unlink(missing_ok=True)
            sys.exit(STATUS_ABANDONED)


def job_env(target: Path, commit: str, jobs: str, extra: list[str]) -> dict[str, str]:
    env = dict(os.environ)
    env.update(CARGO_TARGET_DIR=str(target), CARGO_BUILD_JOBS=jobs, NC_BUILD_COMMIT=commit,
               NC_REMOTE_BOX="1",
               # the page tests' Chromium: Playwright's Ubuntu 24.04 build (provisioning)
               PLAYWRIGHT_HOST_PLATFORM_OVERRIDE="ubuntu24.04-x64")
    # The provisioned venv (nceval's packages) and the Rust toolchains come first.
    env["PATH"] = f"{BOX / 'venv/bin'}:{Path.home() / '.cargo/bin'}:{env.get('PATH', '')}"
    for item in extra:
        key, _, value = item.partition("=")
        env[key] = value
    return env


def cargo_home(env: dict[str, str], src: Path) -> Path:
    """The cargo home cargo uses when run in `src`: a relative CARGO_HOME is relative to
    src, cargo's working directory, not to this process's."""
    return src / env["CARGO_HOME"] if env.get("CARGO_HOME") else Path.home() / ".cargo"


def fetch_locked(src: Path, env: dict[str, str], run=subprocess.run) -> str | None:
    """Warm the cargo cache with every crate of src/Cargo.lock (see the module doc): None
    when they are there (or the tree has no Cargo.lock), else why they are not. A stamp hit
    proves an earlier fetch of these lock bytes, not that the manifests agree with them."""
    lock = src / "Cargo.lock"
    if not lock.is_file():
        return None
    stamp = cargo_home(env, src) / FETCH_STAMPS / hashlib.sha256(lock.read_bytes()).hexdigest()
    if stamp.exists():
        return None
    say(f"fetching the locked dependencies (Cargo.lock {stamp.name[:12]}, new to this box)")
    result = run(["cargo", "fetch", "--locked"], cwd=src, env=env, stdin=subprocess.DEVNULL,
                 stdout=STDERR_FD)
    if result.returncode != 0:
        return (f"`cargo fetch --locked` failed (exit {result.returncode}; its output is "
                "above): the box could not download Cargo.lock's crates (network or "
                "registry, or a Cargo.lock that needs updating), so offline (--frozen) "
                "builds would fail")
    stamp.parent.mkdir(parents=True, exist_ok=True)
    stamp.touch()
    return None


def fetch_preflight(src: Path, env: dict[str, str], run=subprocess.run) -> int | None:
    """fetch_locked for a job about to start: None to go on, else the job's exit status,
    after an ENVIRONMENT INCOMPLETE report naming the cause."""
    failed = fetch_locked(src, env, run)
    if failed is None:
        return None
    print(f"[nc-remote] {INCOMPLETE}: its cargo cache lacks the locked dependencies: "
          f"{failed}; the job did not start", file=sys.stderr, flush=True)
    return STATUS_FETCH_FAILED


def spot_notice() -> str | None:
    """The spot interruption notice, if one is posted; None off EC2 or with none."""
    import urllib.error
    import urllib.request
    try:
        token = urllib.request.urlopen(urllib.request.Request(
            f"{IMDS}/api/token", method="PUT",
            headers={"X-aws-ec2-metadata-token-ttl-seconds": "60"}), timeout=2).read().decode()
        return urllib.request.urlopen(urllib.request.Request(
            f"{IMDS}/meta-data/spot/instance-action",
            headers={"X-aws-ec2-metadata-token": token}), timeout=2).read().decode()
    except (urllib.error.URLError, OSError):
        return None


def warn_on_notice(process: subprocess.Popen, notice=spot_notice) -> None:
    """While the job runs, say once that the box is being reclaimed: the job dies with it
    and nc-remote runs the command again on a new box (its output so far is lost; outputs
    meant to survive go under remote-out/ and are fetched as they are made)."""
    while process.poll() is None:
        if notice():
            print("[nc-remote] SPOT INTERRUPTION NOTICE: this box ends within about 2 "
                  "minutes; the command will be run again on a new box", file=sys.stderr,
                  flush=True)
            return
        time.sleep(NOTICE_POLL_SECONDS)


def kill_on_hangup(process: subprocess.Popen, abandoned: threading.Event) -> None:
    """Kill the job's process group once our stdin (the SSH channel) closes."""
    sys.stdin.buffer.read()
    if process.poll() is None:
        abandoned.set()
        os.killpg(process.pid, signal.SIGTERM)
        time.sleep(5)
        if process.poll() is None:
            os.killpg(process.pid, signal.SIGKILL)


def unfetched_markers() -> list[tuple[Path, dict]]:
    """The markers of finished jobs whose outputs the PC has not fetched yet. A marker
    from before this boot (baked into the image) is removed: its box, and so its
    outputs' owner, is gone."""
    booted = boot_time()
    live = []
    for path in sorted((BOX / "jobs").glob(f"*/{UNFETCHED}/*.json")):
        try:
            if path.stat().st_mtime >= booted:
                live.append((path, json.loads(path.read_text())))
                continue
        except (OSError, ValueError):
            pass
        path.unlink(missing_ok=True)
    return live


def print_unfetched() -> None:
    for _, marker in unfetched_markers():
        print(json.dumps(marker))


def mark_fetched(name: str, run_id: str) -> None:
    (BOX / "jobs" / name / UNFETCHED / f"{run_id}.json").unlink(missing_ok=True)


def mark_unfetched(name: str, run_id: str, paths: list[str], status: int) -> None:
    """Record the job's declared outputs as not yet on the PC (written whole, then
    renamed, so a reader never sees half a marker)."""
    directory = BOX / "jobs" / name / UNFETCHED
    directory.mkdir(parents=True, exist_ok=True)
    partial = directory / f"{run_id}.partial"
    partial.write_text(json.dumps({"name": name, "run_id": run_id, "paths": paths,
                                   "status": status, "ended": now()}))
    partial.rename(directory / f"{run_id}.json")


def undeclared_writes(started: float, declared: list[str]) -> dict[str, int]:
    """Files in the box's home written since `started` outside the job trees, the
    caches and the declared `~/` outputs, counted per group (the first two path parts
    under home). Another job's or a `--sync` upload's writes in that time show too."""
    home = Path.home()
    prune = [str(home / p) for p in HOME_CACHES] + \
        [str(home / p[2:].rstrip("/")) for p in declared if p.startswith("~/")]
    expression = [x for p in prune for x in ("-o", "-path", p)][1:]
    try:
        found = subprocess.run(["find", str(home), "-xdev", "(", *expression, ")", "-prune",
                                "-o", "-type", "f", "-newermt", f"@{int(started)}", "-print"],
                               capture_output=True, text=True, timeout=120).stdout
    except subprocess.TimeoutExpired:
        return {}
    groups: dict[str, int] = {}
    for line in found.splitlines():
        relative = Path(line).relative_to(home)
        if str(relative) in HOME_NOISE:
            continue
        group = "~/" + "/".join(relative.parts[:2])
        groups[group] = groups.get(group, 0) + 1
    return groups


def warn_undeclared(groups: dict[str, int]) -> None:
    if not groups:
        return
    shown = sorted(groups.items(), key=lambda item: -item[1])[:UNDECLARED_SHOWN]
    print(f"[nc-remote] WARNING: UNDECLARED WRITES: {sum(groups.values())} files in the box's "
          "home outside this job's tree (~/ncbox/jobs/NAME) and its --fetch paths were written "
          "during the job; the box's home does not outlive the box (idle stop, replacement, "
          "reclaim). Write outputs under the job's tree (remote-out/) and --fetch them. "
          "(Another job's or a --sync upload's writes in the same time show here too.)\n"
          + "".join(f"[nc-remote]   {group}: {count} files\n" for group, count in shown),
          file=sys.stderr, end="", flush=True)


def stamp_sources(src: Path, tree: Path) -> tuple[int, bool]:
    """Give each file of this job's copy the mtime its content first had in this tree,
    so all the copies of one worktree agree with the shared target: cargo judges
    freshness by mtime, and a copy whose file still holds content the target has since
    been rebuilt away from (another name built an edit, then the edit was undone) would
    otherwise look older than the build and stay stale. A content new to the tree gets
    now. Files whose mtime is already their recorded stamp are not read again.

    Stamps order builds correctly only one after another: two live jobs of one tree
    holding different sources (an edit between two queued jobs) could build in either
    order behind cargo's lock, and the second would find the first's newer artefacts
    fresh. So each live job claims the tree with its copy's content (CLAIMS); a job whose
    content differs from a live claim is told to build in a target of its own (returns
    shared=False). Returns (files newly stamped, shared)."""
    with open(tree / f"{STAMPS}.lock", "w") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        try:
            table = json.loads((tree / STAMPS).read_text())
        except (OSError, ValueError):
            table = {}
        fresh = read_stamps(src, table)
        content = hashlib.blake2b(json.dumps(sorted((k, v[0]) for k, v in fresh.items()))
                                  .encode(), digest_size=16).hexdigest()
        claims = live_claims(tree)
        if any(claim != content for claim in claims.values()):
            return 0, False
        now, changed = time.time_ns(), 0
        for relative, known in fresh.items():
            if known[1] is None:
                known[1], changed = now, changed + 1
            os.utime(src / relative, ns=(known[1], known[1]))
        # files gone from this copy are forgotten: one that comes back is new again
        write_json(tree / STAMPS, fresh)
        claims[process_token(os.getpid())] = content
        write_json(tree / CLAIMS, claims)
    return changed, True


def read_stamps(src: Path, table: dict) -> dict[str, list]:
    """This copy's files: [digest, stamp or None when the content is new, size]."""
    fresh = {}
    for directory, subdirs, files in os.walk(src):
        if Path(directory) == src:
            subdirs[:] = [d for d in subdirs if d not in UNSTAMPED]
        for file in files:
            path = Path(directory) / file
            if path.is_symlink() or not path.is_file():
                continue
            relative = str(path.relative_to(src))
            known = table.get(relative)
            info = path.stat()
            if known and known[1] == info.st_mtime_ns and known[2] == info.st_size:
                fresh[relative] = list(known)
                continue
            digest = file_digest(path)
            fresh[relative] = list(known) if known and known[0] == digest \
                else [digest, None, info.st_size]
            fresh[relative][2] = info.st_size
    return fresh


def process_token(pid: int) -> str:
    """`pid:start` (start in clock ticks since boot), so a reused pid is not the same job."""
    try:
        start = Path(f"/proc/{pid}/stat").read_text().rsplit(")", 1)[1].split()[19]
    except (OSError, IndexError):
        return ""
    return f"{pid}:{start}"


def live_claims(tree: Path) -> dict[str, str]:
    """The tree's claims whose job still runs (on this boot)."""
    try:
        claims = json.loads((tree / CLAIMS).read_text())
    except (OSError, ValueError):
        return {}
    return {token: content for token, content in claims.items()
            if token and process_token(int(token.split(":")[0])) == token}


def write_json(path: Path, value) -> None:
    partial = path.with_suffix(".partial")
    partial.write_text(json.dumps(value))
    partial.rename(path)


def file_digest(path: Path) -> str:
    digest = hashlib.blake2b(digest_size=16)
    with open(path, "rb") as handle:
        for block in iter(lambda: handle.read(1 << 20), b""):
            digest.update(block)
    return digest.hexdigest()


def link_target(src: Path, target: Path) -> None:
    """Make src/target the link to `target` (replaced in one rename: a job of the old
    layout linked its own)."""
    link = src / "target"
    if link.is_symlink() and Path(os.readlink(link)) == target:
        return
    if link.exists() and not link.is_symlink():
        shutil.rmtree(link)
    partial = src / "target.partial"
    partial.unlink(missing_ok=True)
    partial.symlink_to(target)
    partial.rename(link)


def last_used(directory: Path) -> float:
    marker = directory / LAST_USED
    return (marker if marker.exists() else directory).stat().st_mtime


def in_use() -> tuple[set[str], set[str]]:
    """The job names and tree keys a live job (running or waiting) uses, and the jobs
    holding unfetched outputs."""
    names, trees = set(), set()
    for kind in ("running.json", "waiting.json"):
        for path, record in live_records(kind):
            names.add(path.parent.name)
            trees.add(record.get("tree") or path.parent.name)
    names |= {marker["name"] for _, marker in unfetched_markers()}
    return names, trees


def evictable(keep: set[str]) -> list[Path]:
    """Job directories and worktree trees that may go, least recently used first: not
    used by a running or waiting job, holding no unfetched outputs, not PROTECTED, not
    named in `keep`."""
    names, trees = in_use()
    jobs = [d for d in (BOX / "jobs").iterdir() if d.is_dir() and d.name not in names]
    root = BOX / TREES
    jobs += [d for d in root.iterdir() if d.is_dir() and d.name not in trees] \
        if root.is_dir() else []
    return sorted((d for d in jobs if d.name not in keep and not d.name.startswith(PROTECTED)),
                  key=last_used)


def remove_job(directory: Path, why: str) -> None:
    before = shutil.disk_usage(BOX).free
    shutil.rmtree(directory, ignore_errors=True)
    freed = (shutil.disk_usage(BOX).free - before) >> 30
    kind = {TREES: "worktree target", "jobs": "job directory"}.get(directory.parent.name,
                                                                  "directory")
    say(f"removed {kind} {directory.relative_to(BOX)} ({why}): {freed} GiB")


def janitor(keep: set[str]) -> None:
    """Free the box's disk before a job (module doc, "Disk"); `keep` is the starting
    job's name and tree."""
    names, _ = in_use()
    for old in (BOX / "jobs").glob("*/target"):
        if not old.is_symlink() and old.is_dir() and old.parent.name not in names:
            remove_job(old, "the per-name target of the layout before 2026-12-03")
    idle_before = time.time() - PRUNE_IDLE_HOURS * 3600
    for directory in evictable(keep):
        free = shutil.disk_usage(BOX).free
        if free >= PRUNE_FREE_BYTES:
            return
        if last_used(directory) < idle_before:
            remove_job(directory, f"under {PRUNE_FREE_BYTES >> 30} GiB free, unused "
                                  f"{PRUNE_IDLE_HOURS} h")
        elif free < MIN_FREE_BYTES:
            remove_job(directory, f"under {MIN_FREE_BYTES >> 30} GiB free, least recently used")


def drop(names: list[str], root: str = "jobs") -> None:
    """Remove the named jobs' directories (or, with root TREES, worktree trees) whose
    worktrees are gone on the PC, unless in use or PROTECTED."""
    allowed = {d.name: d for d in evictable(set()) if d.parent.name == root}
    for name in names:
        if name in allowed:
            remove_job(allowed[name], "its worktree is gone")


def main() -> int:
    if sys.argv[1:] == ["--status"]:
        print_status()
        return 0
    if sys.argv[1:] == ["--free"]:
        print_free()
        return 0
    if sys.argv[1:2] == ["--drop"]:
        drop(sys.argv[2:])
        return 0
    if sys.argv[1:2] == ["--drop-trees"]:
        drop(sys.argv[2:], TREES)
        return 0
    if sys.argv[1:] == ["--unfetched"]:
        print_unfetched()
        return 0
    if sys.argv[1:2] == ["--fetched"]:
        mark_fetched(*sys.argv[2:4])
        return 0
    args, run_id, outputs = sys.argv[1:], "", []
    if args[:1] == ["--outputs"]:
        run_id, outputs, args = args[1], json.loads(args[2]), args[3:]
    queue_limit = None
    if args[:1] == ["--queue-limit"]:
        queue_limit, args = float(args[1]), args[2:]
    tree_key = None
    if args[:1] == ["--tree"]:
        tree_key, args = args[1], args[2:]
    name, commit, jobs, command, *extra = args
    tree_key = tree_key or name
    job_dir, tree = BOX / "jobs" / name, BOX / TREES / tree_key
    src, target = job_dir / "src", tree / "target"
    target.mkdir(parents=True, exist_ok=True)
    for directory in (job_dir, tree):
        (directory / LAST_USED).touch()
    # on record from the start, so no other job's janitor takes its directories
    waiting = job_dir / "waiting.json"
    waiting.write_text(json.dumps({"since": now(), "pid": os.getpid(), "tree": tree_key}))
    janitor({name, tree_key})
    restamped, shared = stamp_sources(src, tree)
    if shared:
        say(f"target {tree_key} (shared by this worktree's jobs); {restamped} source files "
            "new to it")
    else:
        target = job_dir / "target"
        target.mkdir(exist_ok=True)
        say(f"target of its own ({target}): a live job of this worktree holds other sources "
            "(an edit between queued jobs), so the shared target is not safe now")
    link_target(src, target)
    requested = time.time()
    if spot_notice():
        print("[nc-remote] this box has a spot interruption notice: not starting the job",
              file=sys.stderr, flush=True)
        waiting.unlink(missing_ok=True)
        return STATUS_SPOT_NOTICE
    env = job_env(target, commit, jobs, extra)
    failed = fetch_preflight(src, env)
    if failed is not None:
        waiting.unlink(missing_ok=True)
        return failed
    taken = take_slot(waiting, name, queue_limit)
    if taken is None:
        return STATUS_REQUEUE
    slot, slot_name = taken
    started = time.time()
    busy = sum(slot_held(path) for path in job_slots(name))  # ours included (another lock)
    touch_activity()
    free = shutil.disk_usage(BOX).free
    if free < LOW_DISK_BYTES:
        print(f"[nc-remote] warning: {free >> 30} GiB free on the box", file=sys.stderr)
    running = job_dir / "running.json"
    process = subprocess.Popen([*JOB_SHELL, command], cwd=src,
                               stdin=subprocess.DEVNULL,
                               env=env, start_new_session=True)
    running.write_text(json.dumps({"slot": slot_name, "pid": process.pid, "command": command,
                                   "started": now(), "tree": tree_key}))
    abandoned = threading.Event()
    threading.Thread(target=kill_on_hangup, args=(process, abandoned), daemon=True).start()
    threading.Thread(target=warn_on_notice, args=(process,), daemon=True).start()
    status = process.wait()
    status = STATUS_ABANDONED if abandoned.is_set() else status
    # The marker is written before the slot is let go, so the box is never idle (to its
    # watchdog or the PC) between the job's end and the record of its outputs. A killed
    # job's outputs are kept too: the units it finished are finished work.
    if run_id and outputs:
        mark_unfetched(name, run_id, outputs, status)
    running.unlink(missing_ok=True)
    touch_activity()
    slot.close()
    undeclared = undeclared_writes(started, outputs)
    warn_undeclared(undeclared)
    log_occupancy(name, slot_name, requested, started, status, busy, undeclared)
    return status


def log_occupancy(name: str, slot: str, requested: float, started: float, status: int,
                  busy: int, undeclared: dict[str, int]) -> None:
    """One line per finished job in OCCUPANCY_LOG (one short append: whole lines)."""
    record = {"name": name, "slot": int(slot), "requested": requested, "started": started,
              "ended": time.time(), "wait_s": round(started - requested, 1),
              "status": status, "busy_at_start": busy, "slots": len(job_slots(name)),
              "all_slots": len(list((BOX / "slots").iterdir())), "nproc": os.cpu_count(),
              "undeclared_files": sum(undeclared.values()), "undeclared": undeclared}
    with open(OCCUPANCY_LOG, "a") as log:
        log.write(json.dumps(record) + "\n")


if __name__ == "__main__":
    # os._exit: the hang-up watcher is still blocked reading stdin, and a normal
    # interpreter exit aborts on that thread's buffered-reader lock.
    code = main()
    sys.stdout.flush()
    sys.stderr.flush()
    os._exit(code)
