"""Launch-time gates: every job states its expected wall time (and $) before it starts.

Owner, 2026-11-28: "we can't be forever chasing; this stuff must be considered up front for
efficiency, speed, cost". So a job's plan is binding, checked when it launches, not
discovered afterwards:

  - **An expectation is required.** A tool that launches work states the minutes (and,
    for rented boxes, the USD) it expects: its own estimate (aws_measure, the nceval
    screens, `nceval.train`, `fleet.py`) or the caller's (`nc-remote run
    --expect-minutes N`, or NC_EXPECT_MINUTES from a wrapper). With none, it refuses
    (`Refused`), except the obviously short commands (`default_minutes`).
  - **Big jobs say why.** Over JUSTIFY_MINUTES or JUSTIFY_USD, a job needs a one-line
    `--justify "reason"` (or NC_JUSTIFY) saying why a smaller check will not do.
  - **Recorded.** The expectation, owner and justification go into the job's heartbeat
    (nceval.heartbeat) and one line of the launch ledger (LEDGER_NAME, beside the
    heartbeats); the watchdog (tools/dev/watchdog.py) alerts the owner by name once the
    job runs past OVERRUN_FACTOR x its expected minutes or spends past that x its USD.
  - **Spend attested (owner, 2026-12-01).** A job whose expected USD passes ATTEST_USD is
    refused unless it carries a signed attestation (`NC_ATTEST`, or `--attest`) with three
    answered parts: `cheaper:` why no free or cheaper check (the local screen, a clip subset,
    one rung, free windows) answers the question; `likely:` the free evidence that it is
    likely to pass; `minimal:` why this scope (arms, rungs, clips) is the smallest that
    decides. "Get on with it" is never an attestation. The attestation goes into the ledger.
  - **Planned once.** A gate that passes marks the environment (PLANNED_ENV), so the
    jobs it starts (a train's box batches, an offloaded screen's aws_measure, the command
    on the box) record their own estimates but are not refused again: the parent's plan
    covers them.
"""

from __future__ import annotations

import json
import os
import re
import shlex
import subprocess
import time
from pathlib import Path

from . import heartbeat

#: Past either, a launch needs a justification (owner, 2026-11-28).
JUSTIFY_MINUTES = 15.0
JUSTIFY_USD = 2.0
#: Past this expected USD a launch needs a signed attestation (owner, 2026-12-01).
ATTEST_USD = 0.50
ATTEST_ENV = "NC_ATTEST"
#: The parts an attestation must answer, each with at least ATTEST_MIN_WORDS words.
ATTEST_PARTS = ("cheaper", "likely", "minimal")
ATTEST_MIN_WORDS = 4
#: The watchdog alerts past this multiple of a job's expected minutes or USD.
OVERRUN_FACTOR = 2.0
EXPECT_ENV = "NC_EXPECT_MINUTES"
JUSTIFY_ENV = "NC_JUSTIFY"
#: Set by a passed gate: the jobs it starts are planned by it (module doc).
PLANNED_ENV = "NC_LAUNCH_PLANNED"
#: Who owns a job (an agent's name); else its worktree's name.
OWNER_ENV = "NC_AGENT"
#: Where a box runs a job its launcher on the PC has gated (nceval.cloud's names).
BOX_ENVS = ("NC_ON_BOX", "NC_REMOTE_BOX")
LEDGER_NAME = "launches.jsonl"

#: Commands that are short by nature: an expectation of SHORT_MINUTES unless one is given.
SHORT_MINUTES = 10.0
SHORT_CARGO = ("build", "check", "clippy", "fmt")
#: cargo test options that take a value (the value is not a test-name filter).
CARGO_VALUE_FLAGS = frozenset({"-p", "--package", "-F", "--features", "-j", "--jobs",
                               "--target", "--target-dir", "--profile", "--manifest-path",
                               "--exclude", "--bin", "--example", "--bench", "--color",
                               "--message-format", "-Z", "--config"})


class Refused(SystemExit):
    """A launch without an expectation, or a big one without a justification."""


def owner() -> str:
    """The job's owner: NC_AGENT, else the git worktree's directory name."""
    if os.environ.get(OWNER_ENV):
        return os.environ[OWNER_ENV]
    top = subprocess.run(["git", "rev-parse", "--show-toplevel"], capture_output=True,
                         text=True).stdout.strip()
    return Path(top).name if top else Path.cwd().name


def short_command(command: str) -> bool:
    """Whether `command` is only `cargo build|check|clippy|fmt` or `cargo test` with a
    filter (a test name, or `--test NAME`), after any `cd DIR` and VAR=value prefixes,
    joined by && or ;. Those finish in minutes; anything else must state its time."""
    parts = [p for p in re.split(r"&&|;", command) if p.strip()]
    return bool(parts) and all(_short_part(p) for p in parts)


def _short_part(part: str) -> bool:
    try:
        words = shlex.split(part)
    except ValueError:
        return False
    while words and re.fullmatch(r"[A-Za-z_][A-Za-z0-9_]*=.*", words[0]):
        words = words[1:]
    if len(words) == 2 and words[0] == "cd":
        return True
    if len(words) < 2 or Path(words[0]).name not in ("cargo", "cargo-capped"):
        return False
    words = words[2:] if words[1].startswith("+") else words[1:]  # a +toolchain
    if not words:
        return False
    if words[0] in SHORT_CARGO:
        return True
    return words[0] == "test" and _has_filter(words[1:])


def _has_filter(args: list[str]) -> bool:
    skip = False
    for word in args:
        if skip:
            skip = False
        elif word == "--test":
            return True
        elif word in CARGO_VALUE_FLAGS:
            skip = True
        elif word != "--" and not word.startswith("-"):
            return True
    return False


def expected_minutes(given: float | None, command: str = "") -> float:
    """The job's expected minutes: `given`, else NC_EXPECT_MINUTES, else SHORT_MINUTES for
    a short command (short_command); otherwise Refused."""
    if given is not None:
        return given
    if os.environ.get(EXPECT_ENV):
        return float(os.environ[EXPECT_ENV])
    if command and short_command(command):
        return SHORT_MINUTES
    raise Refused(f"refused: no expected wall time for {command[:120]!r}. Plan before launch: "
                  f"give --expect-minutes N (or {EXPECT_ENV}=N), and over "
                  f"{JUSTIFY_MINUTES:g} min also --justify \"why a smaller check will not do\"")


def attestation(given: str | None = None) -> str | None:
    return given or os.environ.get(ATTEST_ENV) or None


def attestation_gaps(text: str | None) -> list[str]:
    """The ATTEST_PARTS that `text` leaves unanswered ("part: answer; part: answer")."""
    answers: dict[str, str] = {}
    for piece in re.split(r"[;\n]", text or ""):
        name, sep, answer = piece.partition(":")
        if sep:
            answers[name.strip().lower()] = answer.strip()
    return [part for part in ATTEST_PARTS
            if len(answers.get(part, "").split()) < ATTEST_MIN_WORDS]


def justification(given: str | None = None) -> str | None:
    return given or os.environ.get(JUSTIFY_ENV) or None


def add_arguments(parser) -> None:
    """The gate's option for a tool whose estimate is its expectation."""
    parser.add_argument("--justify", metavar="REASON",
                        help=f"why a job over {JUSTIFY_MINUTES:g} min or ${JUSTIFY_USD:g} "
                             f"is needed (recorded; also {JUSTIFY_ENV})")


def adopt(justify: str | None) -> None:
    """Pass a command line's --justify to the jobs this process starts."""
    if justify:
        os.environ[JUSTIFY_ENV] = justify


def gate(label: str, minutes: float, usd: float | None = None, justify: str | None = None,
         beat: heartbeat.Heartbeat | None = None, job_owner: str | None = None,
         attest: str | None = None) -> None:
    """Record `label`'s plan (minutes and USD from now) on `beat` (default the process's
    heartbeat); refuse when the job's whole expectation passes JUSTIFY_MINUTES or JUSTIFY_USD
    without a justification, unless a parent gate or the PC already planned it."""
    beat = beat or heartbeat.current()
    reason = justification(justify)
    parent = os.environ.get(PLANNED_ENV, "")
    planned = (bool(parent) and parent != planned_by()) or any(os.environ.get(e)
                                                                 for e in BOX_ENVS)
    total = beat.expect(minutes, usd, reason, job_owner or owner())
    total_minutes = total["expected_wall_seconds"] / 60
    total_usd = total["expected_usd"] or 0.0
    over = total_minutes > JUSTIFY_MINUTES or total_usd > JUSTIFY_USD
    cost = f", ~${usd:.2f}" if usd is not None else ""
    print(f"plan: {label}: ~{minutes:.1f} min{cost}"
          + (f" (job so far ~{total_minutes:.0f} min, ~${total_usd:.2f})"
             if total_minutes > minutes + 0.05 else "")
          + (f"; justified: {reason}" if reason else ""), flush=True)
    if over and not reason and not planned:
        raise Refused(f"refused: {label} is expected at ~{total_minutes:.0f} min and "
                      f"~${total_usd:.2f}, over {JUSTIFY_MINUTES:g} min or ${JUSTIFY_USD:g}. "
                      f"Run a smaller check, or say why one will not do: --justify \"REASON\" "
                      f"(or {JUSTIFY_ENV})")
    signed = attestation(attest)
    gaps = attestation_gaps(signed)
    if total_usd > ATTEST_USD and gaps and not planned:
        raise Refused(f"refused: {label} is expected to cost ~${total_usd:.2f}, over "
                      f"${ATTEST_USD:g}, without a signed attestation (missing: "
                      f"{', '.join(gaps)}). Set {ATTEST_ENV}=\"cheaper: why no free or "
                      f"cheaper check answers it; likely: the free evidence it will pass; "
                      f"minimal: why this scope is the smallest that decides\"")
    record(label, minutes, usd, reason, beat, signed)
    if signed:
        os.environ[ATTEST_ENV] = signed
    if not planned:
        os.environ[PLANNED_ENV] = planned_by()
    if reason:
        os.environ[JUSTIFY_ENV] = reason


def planned_by() -> str:
    """This process, as PLANNED_ENV names it (its own later gates are still judged)."""
    return f"pid {os.getpid()}"


def record(label: str, minutes: float, usd: float | None, reason: str | None,
           beat: heartbeat.Heartbeat, attest: str | None = None) -> None:
    """One line of the launch ledger (best effort: never stops the job)."""
    line = {"time": time.strftime("%Y-%m-%dT%H:%M:%S"), "job": beat.job,
            "owner": beat.snapshot().get("owner"), "label": label,
            "expected_minutes": round(minutes, 2),
            "expected_usd": None if usd is None else round(usd, 3), "justify": reason,
            "attest": attest,
            "pid": os.getpid()}
    try:
        path = heartbeat.heartbeat_dir() / LEDGER_NAME
        path.parent.mkdir(parents=True, exist_ok=True)
        with path.open("a") as out:
            out.write(json.dumps(line) + "\n")
    except OSError:
        pass
