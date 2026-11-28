#!/usr/bin/env python3
"""The one watchdog over every long-running job: stalls, long waits, deaths and short runs.

Owner, 2026-11-28 (must fix): silent failures stopped work for an hour at a time. Every
long-running tool writes a heartbeat (eval/nceval/heartbeat.py); this reads them all, once a
minute from a systemd user timer (`install`), and alerts (heartbeat.alert: the shared
alerts file and the user journal, never a window) on:

  - FAILED     a job reported a failure (a refusal, a missing input, a guard), or ended
               with fewer results than planned ("done" means every planned item has one);
  - STALL      a running job with no progress for STALL_SECONDS;
  - WAITING    a wait (a box, a build, a scoring place) over WAIT_SECONDS, or over
               1.5 x the time the tool said it should take;
  - DIED       a job whose process is gone (or whose file stopped updating: a box that
               shut itself down) before it finished;
  - OVERRUN    more results than planned (done work being redone: a stale checkpoint);
  - OVERTIME   a live job past launch.OVERRUN_FACTOR x the wall time its launch plan
               expected (nceval.launch: every launch states one), and
  - OVERSPEND  past that multiple of its expected USD; both name the job's owner (the
               agent to tell) and its justification.

With a 1-min timer every incident is alerted within STALL_SECONDS + 1 min = 9 min of its
cause. An alert repeats every REALERT_SECONDS while the problem stays. Jobs not yet on
heartbeats are covered by `legacy_checks` (their logs, the disk and our data's daily growth
(janitor.growth_problem), the build box), the checks
of the earlier run/nanocodec-progress-check.py.

    tools/dev/watchdog.py check        # one pass: problems printed and alerted
    tools/dev/watchdog.py status       # every live job's heartbeat, one line each
    tools/dev/watchdog.py install      # the systemd user timer (every minute)
"""

from __future__ import annotations

import argparse
import json
import os
import re
import shutil
import socket
import subprocess
import sys
import time
from dataclasses import dataclass
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "eval"))
from nceval import heartbeat, launch, levers  # noqa: E402

import janitor  # noqa: E402  (tools/dev: our data's measured growth)

STALL_SECONDS = 8 * 60
WAIT_SECONDS = 8 * 60
#: A tool's stated wait may run this much over before it is flagged.
EXPECTED_SLACK = 1.5
#: A live job's file is rewritten every heartbeat.BEAT_SECONDS: older than this, its
#: process (or box) is taken to be gone.
LOST_SECONDS = 5 * heartbeat.BEAT_SECONDS
REALERT_SECONDS = 30 * 60
#: Problems of jobs that have ended: alerted once, never repeated.
ONCE_KINDS = frozenset({"FAILED", "DIED"})
#: Finished jobs are listed by `status` for this long, then ignored.
RECENT_SECONDS = 24 * 3600
STATE_NAME = "watchdog-state.json"
TIMER_UNIT = "nanocodec-watchdog"
#: The legacy checks that are slow (ssh, the build box) run this often, not every minute.
SLOW_CHECK_SECONDS = 10 * 60
#: Ledger levels whose rows are acceptance evidence: each must carry its CPU charge
#: (2026-11-28: from 11-26 to 11-28 none did, nobody saw it, and the front regressed).
ADOPTION_LEVELS = re.compile(r"^(L1|L2|L3|final-check|quick-probe|screen:|adopt|final|devscreen)")


@dataclass(frozen=True)
class Problem:
    kind: str
    job: str
    message: str

    @property
    def key(self) -> str:
        return f"{self.kind}:{self.job}"


def pid_alive(pid: int) -> bool:
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        return False
    except PermissionError:
        return True
    return True


def judge(beat: dict, now: float, alive=pid_alive, host: str | None = None) -> Problem | None:
    """The problem one heartbeat shows at `now`, or None."""
    job = f"{beat.get('job')} (pid {beat.get('pid')})"
    state = beat.get("state")
    planned, done, skipped = beat.get("planned", 0), beat.get("done", 0), beat.get("skipped", 0)
    if state == heartbeat.FAILED:
        return Problem("FAILED", job, beat.get("reason") or "failed")
    if planned and done > planned:
        return Problem("OVERRUN", job, f"{done} results of {planned} planned: done work is "
                                       f"being redone (a stale checkpoint?)")
    if state == heartbeat.DONE:
        if done + skipped < planned:
            return Problem("FAILED", job, f"'done' with {done} results of {planned} planned")
        return None
    local = beat.get("host") == (host or socket.gethostname())
    if (local and not alive(int(beat.get("pid", 0)))) or now - beat.get("updated", 0) > LOST_SECONDS:
        return Problem("DIED", job, f"gone before finishing: {done} of {planned} done, "
                                    f"last heard {(now - beat.get('updated', 0)) / 60:.0f} min ago "
                                    f"({beat.get('detail') or state})")
    if state == heartbeat.WAITING and beat.get("waiting_since"):
        waited = now - beat["waiting_since"]
        expected = beat.get("expected_seconds")
        limit = max(WAIT_SECONDS, EXPECTED_SLACK * expected) if expected else WAIT_SECONDS
        if waited > limit:
            return Problem("WAITING", job, f"waiting {waited / 60:.0f} min on "
                                           f"{beat.get('waiting_on')} (limit {limit / 60:.0f})")
        return None
    idle = now - beat.get("last_progress", now)
    if beat.get("tracks_progress", True) and idle > STALL_SECONDS:
        return Problem("STALL", job, f"no progress for {idle / 60:.0f} min ({done} of {planned} "
                                     f"done; {beat.get('detail') or 'no detail'})")
    return None


def over_plan(beat: dict, now: float) -> list[Problem]:
    """A live job past OVERRUN_FACTOR x its launch plan's minutes or USD (nceval.launch)."""
    if beat.get("state") in (heartbeat.DONE, heartbeat.FAILED):
        return []
    job = f"{beat.get('job')} (pid {beat.get('pid')})"
    tell = (f"; owner {beat.get('owner') or 'unknown'}"
            + (f"; justified: {beat['justify']}" if beat.get("justify") else ""))
    factor, found = launch.OVERRUN_FACTOR, []
    expected = beat.get("expected_wall_seconds")
    ran = now - beat.get("started", now)
    if expected and ran > factor * expected:
        found.append(Problem("OVERTIME", job, f"running {ran / 60:.0f} min, over {factor:g}x "
                                              f"its expected {expected / 60:.0f} min{tell}"))
    usd, spent = beat.get("expected_usd"), heartbeat.spent_so_far(beat, now)
    if usd and spent > factor * usd:
        found.append(Problem("OVERSPEND", job, f"${spent:.2f} spent, over {factor:g}x its "
                                               f"expected ${usd:.2f}{tell}"))
    return found


def read_beats(directory: Path) -> list[dict]:
    beats = []
    for path in sorted(directory.glob("*.json")):
        try:
            beats.append(json.loads(path.read_text()))
        except (OSError, ValueError):
            continue
    return beats


def heartbeat_problems(directory: Path, now: float, alive=pid_alive) -> list[Problem]:
    """Every heartbeat's problem; finished jobs older than RECENT_SECONDS are skipped."""
    found = []
    for beat in read_beats(directory):
        if now - beat.get("updated", 0) > RECENT_SECONDS:
            continue
        problem = judge(beat, now, alive)
        if problem is not None:
            found.append(problem)
        # A dead job is reported once as DIED; it is not also "over its plan" forever.
        if problem is None or problem.kind != "DIED":
            found += over_plan(beat, now)
    return found


# --- jobs not yet on heartbeats: the earlier progress check's probes -------------------

LEGACY_JOB = re.compile(r"aws_measure\.py|fleet\.py|jetson_drive\.py|nceval\.(screen|quick|"
                        r"train|levels|gpuscore)|bench/report\.py|preview\.py|dedupe")
LEGACY_BAD = re.compile(r"refused|FAILED|Traceback|failed \(status|OVER BUDGET|No space|Killed")
DISK_WARN_GIB = 240


def job_logs() -> dict[str, tuple[str, str]]:
    """{log file: (command, pid)} of the running jobs whose stdout is a file."""
    logs = {}
    for pid in filter(str.isdigit, os.listdir("/proc")):
        try:
            cmd = Path("/proc", pid, "cmdline").read_bytes().replace(b"\0", b" ").decode(
                errors="replace")
            if "bash -c" in cmd or not LEGACY_JOB.search(cmd):
                continue
            out = os.readlink(f"/proc/{pid}/fd/1")
        except OSError:
            continue
        if out.startswith("/") and os.path.isfile(out):
            logs.setdefault(out, (cmd[:90], pid))
    return logs


def tree_cpu(pid: str) -> int:
    """CPU ticks of pid and its descendants (a quiet log with busy children is progress)."""
    total, todo = 0, [pid]
    while todo:
        current = todo.pop()
        try:
            fields = Path("/proc", current, "stat").read_text().rsplit(")", 1)[1].split()
            total += int(fields[11]) + int(fields[12])
            for task in Path("/proc", current, "task").iterdir():
                children = task / "children"
                if children.exists():
                    todo += children.read_text().split()
        except (OSError, IndexError, ValueError):
            pass
    return total


def legacy_checks(prev: dict, state: dict, now: float, data_root: Path) -> list[Problem]:
    """Logs that went quiet with an idle process tree, error lines, a low disk, and (every
    SLOW_CHECK_SECONDS) a stuck Jetson counter or a build-box slot over an hour."""
    found = []
    free = shutil.disk_usage(data_root).free / 2**30
    if free < DISK_WARN_GIB:
        found.append(Problem("DISK", "disk", f"{free:.0f} GiB free (floor 200): free space now"))
    # the floor is a hard stop, not a budget (owner, 2026-11-28): growth alerts long before it
    grown = janitor.growth_problem(data_root)
    if grown:
        found.append(Problem("GROWTH", "disk", grown))
    for path, (cmd, pid) in job_logs().items():
        name = Path(path).name
        cpu = tree_cpu(pid)
        state[f"cpu:{path}"] = cpu
        busy = prev.get(f"cpu:{path}") is not None and cpu - prev[f"cpu:{path}"] > 100
        age = now - os.path.getmtime(path)
        try:
            tail = Path(path).read_text(errors="replace").splitlines()[-4:]
        except OSError:
            tail = []
        if age > STALL_SECONDS and not busy and "nc-remote run" not in cmd:
            found.append(Problem("STALL", name, f"no output for {age / 60:.0f} min "
                                                f"({cmd.strip()[:70]})"))
        bad = [line for line in tail if LEGACY_BAD.search(line)]
        if bad:
            found.append(Problem("ERROR", name, bad[-1][:160]))
    if now - prev.get("slow_checked", 0) >= SLOW_CHECK_SECONDS:
        state["slow_checked"] = now
        found += build_box_checks(now)
        found += ledger_problems(now)
    else:
        state["slow_checked"] = prev.get("slow_checked", 0)
    return found


def ledger_pricing(rows: list[dict], day: str) -> tuple[int, int, int]:
    """(adoption-class rows, priced ones, ones with neither a cost nor a reason) of `day`."""
    today = [r for r in rows if str(r.get("date", ""))[:10] == day
             and ADOPTION_LEVELS.match(str(r.get("level") or ""))]
    priced = sum(r.get("x86_pct") is not None for r in today)
    unpriced = sum(not levers.costed(r) for r in today)
    return len(today), priced, unpriced


def ledger_problems(now: float) -> list[Problem]:
    """An alert when today's acceptance rows carry no CPU charge (`ledger_pricing`)."""
    day = time.strftime("%Y-%m-%d", time.gmtime(now))
    try:
        rows = levers.read_rows(levers.spool_path())
    except OSError:
        return []
    total, priced, unpriced = ledger_pricing(rows, day)
    try:
        refused = ledger_pricing(levers.read_rows(levers.unpriced_path()), day)[0]
    except OSError:
        refused = 0
    if not unpriced and not refused:
        return []
    return [Problem("UNPRICED", "ledger", f"{unpriced} of today's {total} ledger acceptance rows "
                                          f"have no cost ({priced} priced), and {refused} rows were "
                                          f"refused for no cost (levers-unpriced.jsonl): their "
                                          f"verdicts are quality only, never adoptions")]


def build_box_checks(now: float) -> list[Problem]:
    remote = Path.home() / "nanocodec-data" / "bin" / "nc-remote"
    if not remote.exists():
        return []
    try:
        shown = subprocess.run(["timeout", "60", str(remote), "status"], capture_output=True,
                               text=True).stdout
    except OSError:
        return []
    found = []
    for match in re.finditer(r"slot (\d+): (\S+) since (\S+?)Z", shown):
        started = time.mktime(time.strptime(match.group(3), "%Y-%m-%dT%H:%M:%S")) - time.timezone
        if now - started > 3600:
            found.append(Problem("LONG", f"build-box slot {match.group(1)}",
                                 f"{match.group(2)}: {(now - started) / 60:.0f} min"))
    return found


# --- alerting ---------------------------------------------------------------------------

def report(problems: list[Problem], prev: dict, state: dict, now: float, say=heartbeat.alert) -> int:
    """Alert each problem new since the last pass, or again every REALERT_SECONDS; returns
    how many were alerted."""
    alerted = prev.get("alerted", {})
    keep, count = {}, 0
    for problem in problems:
        last = alerted.get(problem.key)
        # A finished job's FAILED or DIED does not change, so it is alerted once; only a
        # live problem (STALL, WAIT, OVERTIME, DISK...) repeats every REALERT_SECONDS.
        if last is None or (problem.kind not in ONCE_KINDS and now - last >= REALERT_SECONDS):
            say(f"watchdog {problem.kind}", f"{problem.job}: {problem.message}")
            last, count = now, count + 1
        keep[problem.key] = last
    state["alerted"] = keep
    return count


def check(directory: Path, legacy: bool = True, now: float | None = None) -> list[Problem]:
    now = now or time.time()
    state_path = directory / STATE_NAME
    try:
        prev = json.loads(state_path.read_text())
    except (OSError, ValueError):
        prev = {}
    state: dict = {}
    problems = heartbeat_problems(directory, now)
    if legacy:
        problems += legacy_checks(prev, state, now, directory.parents[1])
    report(problems, prev, state, now)
    directory.mkdir(parents=True, exist_ok=True)
    state_path.write_text(json.dumps(state))
    return problems


def status(directory: Path, now: float) -> None:
    day = time.strftime("%Y-%m-%d", time.gmtime(now))
    try:
        total, priced, _ = ledger_pricing(levers.read_rows(levers.spool_path()), day)
        share = f"{100 * priced / total:.0f} %" if total else "n/a"
        print(f"ledger {day}: {total} acceptance rows, {priced} priced ({share})")
    except OSError:
        print(f"ledger {day}: spool unreadable")
    for beat in read_beats(directory):
        if now - beat.get("updated", 0) > RECENT_SECONDS:
            continue
        waited = (f" waiting on {beat['waiting_on']} {(now - beat['waiting_since']) / 60:.0f} min"
                  if beat.get("waiting_on") and beat.get("waiting_since") else "")
        print(f"{beat.get('state'):8} {beat.get('job')} pid {beat.get('pid')}: "
              f"{beat.get('done')} of {beat.get('planned')} done, last progress "
              f"{(now - beat.get('last_progress', now)) / 60:.0f} min ago{waited}")


def install() -> None:
    units = Path.home() / ".config" / "systemd" / "user"
    units.mkdir(parents=True, exist_ok=True)
    (units / f"{TIMER_UNIT}.service").write_text(
        "[Unit]\nDescription=nanocodec watchdog: stalled, waiting, dead or short jobs\n\n"
        f"[Service]\nType=oneshot\nExecStart=-{sys.executable} {Path(__file__).resolve()} check\n")
    (units / f"{TIMER_UNIT}.timer").write_text(
        "[Unit]\nDescription=nanocodec watchdog, every minute\n\n"
        "[Timer]\nOnBootSec=2min\nOnUnitActiveSec=1min\nAccuracySec=10s\n\n"
        "[Install]\nWantedBy=timers.target\n")
    subprocess.run(["systemctl", "--user", "daemon-reload"], check=True)
    subprocess.run(["systemctl", "--user", "enable", "--now", f"{TIMER_UNIT}.timer"], check=True)
    print(f"installed {TIMER_UNIT}.timer; alerts go to {heartbeat.alerts_file()} and "
          f"`journalctl --user -t {heartbeat.JOURNAL_TAG}`")


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("action", choices=("check", "status", "install"), nargs="?",
                        default="check")
    parser.add_argument("--no-legacy", action="store_true",
                        help="heartbeats only (no log, disk, Jetson or build-box probes)")
    args = parser.parse_args(argv)
    directory = heartbeat.heartbeat_dir()
    if args.action == "install":
        install()
        return 0
    if args.action == "status":
        status(directory, time.time())
        return 0
    problems = check(directory, legacy=not args.no_legacy)
    for problem in problems:
        print(f"{problem.kind} {problem.job}: {problem.message}")
    if not problems:
        print("OK")
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
