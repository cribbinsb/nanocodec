"""Stored own-encoder commands written before explicit layer counts were coded exactly.

Until 2026-12-05 our CLI's `--temporal-layers 1` meant "no layer count asked for": the preset's
own structure (H.264's gated L1T3, the fast AV1/AV2 rungs' layers). Since then it codes a flat
stream, and no option keeps the preset's structure. The benchmark record's commands carried the
flag until then, so stored history days and templates still do. Two kinds of reader use this:

- one that re-runs a stored command with a newer binary (curvecheck's baseline points,
  fastfront's template day) passes it through `current_argv`, which drops the flag when the
  command was planned for an encoder from before the change, so it codes what it coded; its
  stored argv, job ids and digests stay as they are;
- one that turns a benchmark template into a new day's command (tools/bench/history_plan.py)
  drops it when the day's encoder codes exact counts (`codes_exact_counts`).

Legacy is decided from the encoder commit a command is planned for: its tree has no
`nc_encoder::requested_temporal_layers`, the function every front end maps an explicit count
through since the change. Not from the executable's name or the plan's age: a command planned
for a newer encoder keeps an explicit flat request. A command without the flag needs no commit.
"""

from __future__ import annotations

import subprocess
from functools import lru_cache
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
#: The legacy spelling of "the preset's own structure" in our commands.
LEGACY_FLAG = ["--temporal-layers", "1"]
#: Where the exact-count mapping lives since the change, and its name.
MAPPING_FILE = "crates/nc-encoder/src/session_switches.rs"
MAPPING_NAME = "pub fn requested_temporal_layers"


def _git(*args: str) -> subprocess.CompletedProcess:
    return subprocess.run(["git", "-C", str(REPO), *args], capture_output=True, text=True)


@lru_cache(maxsize=None)
def codes_exact_counts(commit: str) -> bool:
    """Whether the encoder at `commit` codes an explicit layer count exactly (its tree has the
    mapping). An unknown commit, or a file that is there but cannot be read, is an error, never
    a guess; a tree without the file is from before the change."""
    if _git("cat-file", "-e", f"{commit}^{{commit}}").returncode != 0:
        raise ValueError(f"commit {commit!r} is not in this repository: cannot tell what its "
                         f"--temporal-layers meant")
    if _git("cat-file", "-e", f"{commit}:{MAPPING_FILE}").returncode != 0:
        return False
    source = _git("show", f"{commit}:{MAPPING_FILE}")
    if source.returncode != 0:
        raise RuntimeError(f"{commit}:{MAPPING_FILE} exists but could not be read: "
                           f"{source.stderr.strip()}")
    return MAPPING_NAME in source.stdout


def legacy_flag_at(argv: list[str]) -> int | None:
    """Where `argv` holds the legacy pair, or None."""
    for i in range(len(argv) - len(LEGACY_FLAG) + 1):
        if argv[i:i + len(LEGACY_FLAG)] == LEGACY_FLAG:
            return i
    return None


def without_legacy_flag(argv: list[str]) -> list[str]:
    """`argv` without its legacy pair (as it is when it has none)."""
    at = legacy_flag_at(argv)
    return argv if at is None else argv[:at] + argv[at + len(LEGACY_FLAG):]


#: A job's `structure` value that asks for a deliberately flat control
#: (tools/bench/history_plan.FLAT_STRUCTURE): its flag is meant.
FLAT_CONTROL = "flat"


def misread_jobs(jobs: list[dict]) -> list[str]:
    """The ids of history jobs that would code flat by accident: the legacy flag in the command
    of a job planned for an encoder that codes explicit counts exactly (`history_commit`), and
    not a deliberate flat control. 2026-12-10: the 12-09 history day was staged from the 12-04
    jobs with only the binary renamed, so 943ed9d79 coded H.264, AV1 veryfast/faster and AV2
    fast/faster flat, and the history series showed a 3-7 point H.264 loss that the encoder
    did not have (~/nanocodec-data/work/h264-regression-1204-1209.md)."""
    return [job["id"] for job in jobs
            if job.get("history_commit") and job.get("structure") != FLAT_CONTROL
            and legacy_flag_at(job["argv"]) is not None
            and codes_exact_counts(job["history_commit"])]


def current_argv(argv: list[str], planned_for: str) -> tuple[list[str], bool]:
    """`argv` of our encoder as a current binary must run it to code what it was planned to
    code for the encoder at commit `planned_for`, and whether it was translated."""
    if legacy_flag_at(argv) is None or codes_exact_counts(planned_for):
        return argv, False
    return without_legacy_flag(argv), True
