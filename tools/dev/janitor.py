#!/usr/bin/env python3
"""The janitor: removes our finished work's regenerable scratch, and watches our data's growth.

Owner, 2026-11-28: "you must only retain what is actually needed; workspaces etc must be
cleaned up when no longer needed. Disk discipline is mandatory." Each tool cleans up its own
workspace when it ends (aws_measure's staging, aws_cpu_ab's clips, the bench's score passes);
this is the backstop for work that ended without its cleanup, run every JANITOR_HOURS by a
systemd user timer (`install`):

  - finished worktrees: a registered worktree under worktrees/ that no manifest entry keeps,
    with no local changes or untracked files, whose HEAD is in main or an archive ref, that
    no process uses and nothing touched for WORKTREE_IDLE_HOURS: `git worktree remove`
    (never --force), then its target under targets/;
  - stale targets: targets/<name> no entry keeps, with no live worktree of that name, unused
    and idle for TARGET_IDLE_HOURS; a worktree's in-tree target/ the same way;
  - the shared pre-land targets (land.sh's land-tree-N): `prune_target`, each under its
    slot lock so no lander builds in it meanwhile;
  - the tools' own caches: aws_measure's staging and kept GPU streams, aws_cpu_ab's builds,
    clips and leftovers, and the manifest's declared-regenerable paths (retention.sweep);
  - usage: our data's size, one line per run in USAGE_LOG; the watchdog alerts when it grew
    more than GROWTH_ALERT_GB in a day (`growth`), long before the 200 GiB floor.

    tools/dev/janitor.py run [--apply]          # list (default) or remove
    tools/dev/janitor.py prune-target DIR [--cap-gb N]  # one cargo target (land.sh)
    tools/dev/janitor.py usage                  # record and print our data's size and growth
    tools/dev/janitor.py install                # the systemd user timer

Every removal goes through retention.guard (owner "janitor") or a tool's own guarded prune.
"""

from __future__ import annotations

import argparse
import fcntl
import json
import shutil
import subprocess
import sys
import time
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO / "eval"))
sys.path.insert(0, str(REPO / "tools" / "dev"))
from nceval import retention  # noqa: E402

OWNER = "janitor"
GB = 1e9
HOUR = 3600
#: The timer's period: finished work's scratch lives at most this long past its grace.
JANITOR_HOURS = 6
#: A clean, landed worktree or an unused target idle this long is a finished agent's: a
#: worktree's commits are all in main or an archive ref, and a cold rebuild costs minutes.
WORKTREE_IDLE_HOURS = 6
TARGET_IDLE_HOURS = 6
#: The shared pre-land targets (land.sh LAND_TARGET_NAME-N, LAND_SLOTS) and their locks.
LAND_TARGET_PREFIX = "land-tree-"
#: A pre-land target's cap: one workspace's gate (check, clippy) and gate-test (the unit
#: tests, since 2026-12-04) builds take ~8 GB (2026-12-04: gate 4.8 GB, gate-test 3.0 GB);
#: every other worktree's copies of the workspace crates (their paths give new hashes) and
#: their incremental sessions are dead weight (2026-11-28: 16 GB, 15 of it incremental).
LAND_TARGET_CAP_GB = 10.0
#: Artifacts not rebuilt or used for this long go first (cargo rebuilds a missing one).
ARTIFACT_IDLE_HOURS = 24
#: What a cargo profile directory holds per crate build: removing any entry only makes
#: cargo rebuild that crate.
PROFILE_PARTS = ("incremental", "deps", ".fingerprint", "build", "examples")
#: Our data's size, one JSON line per measurement; growth over a day past this alerts.
USAGE_LOG = "run/data-usage.jsonl"
USAGE_KEEP_DAYS = 30
GROWTH_ALERT_GB = 20.0
DAY = 24 * HOUR
MAIN_REFS = ("refs/heads/main", "refs/remotes/origin/main")
ARCHIVE_REFS = ("refs/archive", "refs/tags/archive")
TIMER_UNIT = "nanocodec-janitor"
#: The timer's own worktree (retention.toml keeps it), detached at main.
TOOL_TREE = "worktrees/janitor"


def say(line: str) -> None:
    print(line, flush=True)


def git(*args: str, cwd: Path = REPO) -> subprocess.CompletedProcess:
    return subprocess.run(["git", "-C", str(cwd), *args], capture_output=True, text=True)


def idle_hours(path: Path, skip: tuple[str, ...] = ()) -> float:
    """Hours since anything under `path` (but the top-level names in `skip`) changed."""
    newest = path.lstat().st_mtime
    for child in path.iterdir():
        if child.name not in skip:
            newest = max(newest, retention._walk(child)[1])
    return (time.time() - newest) / HOUR


def remove(path: Path, apply: bool, why: str) -> int:
    size = retention.entry_bytes(path) if path.exists() else 0
    say(f"{'removed' if apply else 'would remove'} {size / GB:7.2f} GB  {path}  ({why})")
    if apply:
        shutil.rmtree(path) if path.is_dir() and not path.is_symlink() else path.unlink()
    return size


# --- worktrees and targets ------------------------------------------------------------


def worktrees() -> dict[Path, str]:
    """{registered worktree path: its HEAD sha}."""
    found, path = {}, None
    for line in git("worktree", "list", "--porcelain").stdout.splitlines():
        if line.startswith("worktree "):
            path = Path(line.split(" ", 1)[1])
        elif line.startswith("HEAD ") and path is not None:
            found[path] = line.split(" ", 1)[1]
    return found


def landed(sha: str) -> bool:
    """`sha` is in main or an archive ref: removing its worktree loses no commit."""
    out = git("for-each-ref", "--contains", sha, "--format=%(refname)",
              *MAIN_REFS, *ARCHIVE_REFS).stdout
    return bool(out.strip())


def finished_worktree(path: Path, sha: str, idle_hours_min: float = WORKTREE_IDLE_HOURS) -> str | None:
    """Why the worktree is not finished (None: it is)."""
    if retention.guard(path, OWNER) is not None:
        return "kept by the manifest"
    if git("status", "--porcelain", "--ignore-submodules", cwd=path).stdout.strip():
        return "local changes or untracked files"
    if not landed(sha):
        return "commits not in main or an archive ref"
    who = retention.in_use(path)
    if who:
        return who
    idle = idle_hours(path, skip=("target", ".git"))
    if idle < idle_hours_min:
        return f"touched {idle:.0f} h ago (idle limit {idle_hours_min:.0f} h)"
    return None


def sweep_worktrees(apply: bool) -> int:
    root = retention.data_root() / "worktrees"
    targets = retention.data_root() / retention.TARGETS
    freed = 0
    for path, sha in sorted(worktrees().items()):
        if path.parent != root:
            continue
        why = finished_worktree(path, sha)
        if why is not None:
            continue
        freed += retention.entry_bytes(path)
        say(f"{'removed' if apply else 'would remove'} worktree {path} (clean, landed, idle)")
        if apply and git("worktree", "remove", str(path)).returncode != 0:
            say(f"  git worktree remove refused {path}: left")
            continue
        target = targets / path.name
        if target.exists() and retention.check(target) is None and \
                retention.in_use(target) is None:
            freed += remove(target, apply, "the removed worktree's target")
    return freed


def sweep_targets(apply: bool) -> int:
    """Targets of no live worktree, and worktrees' in-tree target/, idle and unused."""
    data = retention.data_root()
    live = {p.name for p in worktrees()}
    candidates = [t for t in sorted((data / retention.TARGETS).iterdir())
                  if t.is_dir() and t.name not in live
                  and not t.name.startswith(LAND_TARGET_PREFIX)] \
        if (data / retention.TARGETS).is_dir() else []
    candidates += [w / "target" for w in worktrees() if (w / "target").is_dir()]
    freed = 0
    for target in candidates:
        if retention.guard(target, OWNER) is not None or retention.in_use(target):
            continue
        if idle_hours(target) >= TARGET_IDLE_HOURS:
            freed += remove(target, apply, f"idle over {TARGET_IDLE_HOURS} h, unused")
    return freed


# --- cargo targets ----------------------------------------------------------------------


def profile_dirs(target: Path) -> list[Path]:
    """The profile directories (debug, release, gate, ...; per triple too) of a target."""
    found = []
    for directory in [target, *(d for d in target.iterdir() if d.is_dir())]:
        for profile in directory.iterdir() if directory.is_dir() else ():
            if profile.is_dir() and (profile / "deps").is_dir():
                found.append(profile)
    return found


def artifacts(target: Path) -> list[tuple[float, int, Path]]:
    """(last change, bytes, path) of every per-crate entry of the target's profiles."""
    found = []
    for profile in profile_dirs(target):
        for part in PROFILE_PARTS:
            for entry in (profile / part).iterdir() if (profile / part).is_dir() else ():
                size, newest = retention._walk(entry)
                found.append((newest, size, entry))
    return sorted(found)


def prune_target(target: Path, cap_bytes: int, idle_s: float = ARTIFACT_IDLE_HOURS * HOUR,
                 now: float | None = None) -> int:
    """A cargo target within `cap_bytes`: its artifacts idle over `idle_s` go, then the
    oldest until it fits (cargo rebuilds what it misses). The caller makes sure no cargo
    runs in it (land.sh's slot lock). Returns bytes freed."""
    now = time.time() if now is None else now
    entries = artifacts(target)
    total = retention._walk(target)[0]
    freed = 0
    for newest, size, path in entries:
        if now - newest < idle_s and total - freed <= cap_bytes:
            break
        shutil.rmtree(path, ignore_errors=True) if path.is_dir() else path.unlink(missing_ok=True)
        freed += size
    return freed


def prune_land_targets(apply: bool) -> int:
    """Each pre-land target, when its slot is free (a lander holds the lock while building)."""
    data = retention.data_root()
    freed = 0
    for target in sorted((data / retention.TARGETS).glob(f"{LAND_TARGET_PREFIX}*")):
        lock_path = data / "locks" / target.name
        lock_path.parent.mkdir(parents=True, exist_ok=True)
        with lock_path.open("a") as lock:
            try:
                fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
            except BlockingIOError:
                say(f"{target}: a lander holds it; pruned on its next land")
                continue
            if apply:
                gone = prune_target(target, int(LAND_TARGET_CAP_GB * GB))
                say(f"pruned {gone / GB:.2f} GB from {target}")
                freed += gone
    return freed


# --- the tools' caches ------------------------------------------------------------------


def sweep_tool_caches(apply: bool) -> int:
    if not apply:
        return retention.sweep(apply=False, say=say)
    import aws_cpu_ab
    import aws_measure
    sys.path.insert(0, str(REPO / "tools" / "bench"))
    import localscreen
    freed = aws_measure.sweep_staging() + aws_measure.prune_cloud_points()
    freed += localscreen.sweep()  # the local screens' clips and scratch no live process holds
    gone = aws_measure.prune_prebuilt()
    freed += aws_cpu_ab.prune()
    say(f"tool caches: {freed / GB:.2f} GB and {gone} kept GPU stream homes")
    return freed + retention.sweep(apply=True, say=say)


# --- usage and growth -------------------------------------------------------------------


def record_usage(now: float | None = None) -> dict:
    """Measure our data's size (one walk, ~20 s), append it to USAGE_LOG (keeping
    USAGE_KEEP_DAYS) and return the record with its day's growth."""
    now = time.time() if now is None else now
    data = retention.data_root()
    used = retention._walk(data)[0]
    log = data / USAGE_LOG
    rows = [json.loads(line) for line in log.read_text().splitlines()] if log.exists() else []
    rows = [r for r in rows if now - r["time"] < USAGE_KEEP_DAYS * DAY]
    rows.append({"time": now, "bytes": used})
    log.parent.mkdir(parents=True, exist_ok=True)
    log.write_text("".join(json.dumps(r) + "\n" for r in rows))
    return {"bytes": used, "growth_gb_day": growth(rows, now)}


def growth(rows: list[dict], now: float) -> float | None:
    """GB our data grew over the last day: against the latest measurement at least a day
    old (None until there is one)."""
    old = [r for r in rows if now - r["time"] >= DAY]
    if not old or not rows:
        return None
    return (rows[-1]["bytes"] - old[-1]["bytes"]) / GB


def growth_problem(data: Path, now: float | None = None) -> str | None:
    """The watchdog's check: a message when our data grew past GROWTH_ALERT_GB in a day."""
    log = data / USAGE_LOG
    if not log.exists():
        return None
    rows = [json.loads(line) for line in log.read_text().splitlines() if line.strip()]
    grown = growth(rows, time.time() if now is None else now)
    if grown is None or grown <= GROWTH_ALERT_GB:
        return None
    return (f"our data grew {grown:.0f} GB in a day (alert over {GROWTH_ALERT_GB:.0f}), now "
            f"{rows[-1]['bytes'] / GB:.0f} GB: `tools/dev/janitor.py run` and "
            f"`retention.py status --all` show what holds it")


# --- entry points -----------------------------------------------------------------------


def run(apply: bool) -> int:
    freed = sweep_worktrees(apply) + sweep_targets(apply)
    freed += prune_land_targets(apply) + sweep_tool_caches(apply)
    say(f"{'freed' if apply else 'removable'}: {freed / GB:.1f} GB")
    usage = record_usage()
    say(f"our data: {usage['bytes'] / GB:.0f} GB"
        + (f", {usage['growth_gb_day']:+.1f} GB in a day"
           if usage["growth_gb_day"] is not None else ""))
    return 0


def install() -> None:
    """The timer, running the janitor of main from its own detached worktree (TOOL_TREE),
    moved to main's head before each run: the shared checkout and agents' trees sit on
    other branches, and an agent's tree is itself swept once finished."""
    tree = retention.data_root() / TOOL_TREE
    if not tree.exists():
        subprocess.run(["git", "-C", str(REPO), "worktree", "add", "--detach", str(tree),
                        "main"], check=True)
    units = Path.home() / ".config" / "systemd" / "user"
    units.mkdir(parents=True, exist_ok=True)
    (units / f"{TIMER_UNIT}.service").write_text(
        "[Unit]\nDescription=nanocodec janitor: finished work's scratch, our data's growth\n\n"
        "[Service]\nType=oneshot\nNice=10\nIOSchedulingClass=idle\n"
        f"ExecStartPre={shutil.which('git')} -C {tree} checkout --quiet --detach main\n"
        f"ExecStart=-{sys.executable} {tree}/tools/dev/janitor.py run --apply\n")
    (units / f"{TIMER_UNIT}.timer").write_text(
        f"[Unit]\nDescription=nanocodec janitor, every {JANITOR_HOURS} h\n\n"
        f"[Timer]\nOnBootSec=15min\nOnUnitActiveSec={JANITOR_HOURS}h\n\n"
        "[Install]\nWantedBy=timers.target\n")
    subprocess.run(["systemctl", "--user", "daemon-reload"], check=True)
    subprocess.run(["systemctl", "--user", "enable", "--now", f"{TIMER_UNIT}.timer"], check=True)
    say(f"installed {TIMER_UNIT}.timer (every {JANITOR_HOURS} h, from {tree})")


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    sub = parser.add_subparsers(dest="command", required=True)
    sub.add_parser("run").add_argument("--apply", action="store_true")
    prune = sub.add_parser("prune-target")
    prune.add_argument("target", type=Path)
    prune.add_argument("--cap-gb", type=float, default=LAND_TARGET_CAP_GB)
    sub.add_parser("usage")
    sub.add_parser("install")
    args = parser.parse_args(argv)
    if args.command == "run":
        return run(args.apply)
    if args.command == "prune-target":
        if args.target.is_dir():
            gone = prune_target(args.target, int(args.cap_gb * GB))
            say(f"pruned {gone / GB:.2f} GB of stale artifacts from {args.target}")
        return 0
    if args.command == "usage":
        usage = record_usage()
        say(json.dumps(usage))
        return 0
    install()
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
